//! The window host for the shared front end and the manual platform test bindings.

use std::{collections::BTreeMap, io, path::PathBuf, sync::Arc, time::Duration};

#[cfg(feature = "audio-device")]
use cs_audio::output::{CpalBackend, RealtimeOutput};
use cs_client::{
    capture::{Content, Scene},
    front::{
        EndScreen, FrameLimits, FrontCommand, FrontOptions, FrontRuntime, Screen, ScreenAction, SessionPort,
        cursor::load_system_cursors,
        messages::{ClientMessage, SessionRole},
        session::{SessionError, SessionEvent},
        stub::StubConfig,
        window_icon::apply_window_icon,
    },
    input::routing::DragMotion as InputDragMotion,
    net::{NetConfig, NetSessionPort, realm_tls},
    screenshot::Screenshots,
    settings::{
        diagnostics::{self, Folders},
        display::{Display, DisplayNotice, PresentSizes, WindowDisplay, initial_window_on},
        flags::{CliError, PreparedSettings, show_startup_error},
        window::Service,
    },
    startup::{StartupStep, StartupTrace},
    stats::{EntryCounts, Gauges, RenderFigures},
    tasks::ClientTasks,
};
use cs_engine::{
    assets::{
        Result,
        classes::RequestClasses,
        manager::AssetSource,
        textures::{HeldTextures, ManagedTextures, ReadFailures, texture_reader},
    },
    clock::FrameTime,
    frame::{FrameHost, FrameLoop, FrameStep},
    tasks::{PoolConfig, TaskClass, TaskSender},
};
use cs_platform::clipboard::Clipboard;
use cs_platform::clock::monotonic_now;
use cs_platform::input::{ButtonState, InputEvent, KeyCode, PhysicalKey};
use cs_platform::paths::Paths;
use cs_platform::window::{
    App, CursorGrab, CursorHandle, CursorImage, CursorMode, CursorShape, DisplayCapabilities, DragMotion,
    ModePlan, MonitorChoice, MonitorInfo, PixelRect, PixelSize, PlatformEvent, RgbaImage, VideoModeRequest,
    WindowContext, WindowEvent, WindowMode,
};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::{Profile, ProfileSource};
use cs_render::{
    Color, FrameResult, GpuDevice, ProfileSettings, RenderSettings, WindowRenderer,
    texture::{LoadState, TextureAsset, TextureCache, TextureCacheConfig},
    ui::{UiRenderer, UiTextureView},
};
use cs_ui::{BoxAnswer, ImePurpose, UiEvent, UiPlatform, draw::UiDrawList, placement::UiScale};

/// How long a smoke test may take before it counts as a failure.
const SMOKE_TEST_TIMEOUT: Duration = Duration::from_secs(120);

const CLEAR: Color = Color {
    r: 0.05,
    g: 0.08,
    b: 0.16,
    a: 1.0,
};
const CLEAR_TEXT_INPUT: Color = Color {
    r: 0.05,
    g: 0.16,
    b: 0.08,
    a: 1.0,
};

/// The windowed client.
pub struct ClientApp {
    gpu: Option<WindowRenderer>,
    smoke_test: Option<u64>,
    input_log: bool,
    render_settings: RenderSettings,
    startup: Option<Startup>,
    probe_settings: Option<PreparedSettings>,
    frame_loop: FrameLoop,
    front: Option<WindowFront>,
    exit_code: u8,
    fixed_frame: bool,
    recovering_gpu: bool,
    frames: u64,
    started_at: Duration,
    error: Option<String>,
    text_input: bool,
    cursor_step: u8,
    grab: CursorGrab,
    clipboard: Option<Clipboard>,
    /// The worker pool (ENG-040, ENG-042), from start-up after the audio output (ENG-130) until quit (ENG-131).
    tasks: Option<ClientTasks>,
    /// The exit code for [`Self::error`]: 1, or PLAT-063's 3 for a start-up error.
    error_code: u8,
}

pub struct Startup {
    pub settings: PreparedSettings,
    pub developer: bool,
    pub stub: Option<StubConfig>,
    pub paths: Paths,
    pub crash_report: Option<PathBuf>,
    /// The network thread's settings (ENG-140).
    pub net: NetConfig,
    /// The worker pool's settings (ENG-140).
    pub tasks: PoolConfig,
    /// The asset manager's keep time, entry limit and budgets (ENG-140).
    pub assets: cs_engine::assets::manager::AssetConfig,
    /// F3's apply budgets and F4's dispatch limits (ENG-140).
    pub frame_limits: FrameLimits,
    /// F3's wait in a loading context, `engine.loading_wait_ms` (ENG-070).
    pub loading_wait: Duration,
    /// `dev.reload_debounce_ms` (ENG-085): how long a folder package's file is left alone before it is reloaded.
    pub reload_debounce: Duration,
    /// `--stats-file` (ENG-122); `main` sets it only in developer mode.
    pub stats_file: Option<PathBuf>,
    /// The presentation random source's seed (ENG-100): `effects.seed` as `main` resolved it once.
    pub presentation_seed: u64,
    /// PLAT-062's `Effective Configuration` for `write_diagnostics` (SET-074): the configuration loaded at
    /// start-up.
    pub effective_config: String,
    /// ENG-130's steps up to the settings file; `started` adds the rest.
    pub trace: StartupTrace,
}

impl ClientApp {
    /// A client; `smoke_test` frames to render before exiting, if any.
    pub fn new(
        smoke_test: Option<u64>,
        input_log: bool,
        frame_loop: FrameLoop,
        render_settings: RenderSettings,
        startup: Startup,
    ) -> Self {
        let now = monotonic_now();
        Self {
            gpu: None,
            smoke_test,
            input_log,
            render_settings,
            startup: Some(startup),
            probe_settings: None,
            frame_loop,
            front: None,
            exit_code: 0,
            fixed_frame: false,
            recovering_gpu: false,
            frames: 0,
            started_at: now,
            error: None,
            text_input: false,
            cursor_step: 0,
            grab: CursorGrab::None,
            clipboard: None,
            tasks: None,
            error_code: 1,
        }
    }

    fn recover_graphics(&mut self, ctx: &mut WindowContext<'_>, device_failed: bool) -> bool {
        let Some(front) = &mut self.front else {
            return false;
        };
        if !front.recover_render_error(ctx, device_failed && !self.recovering_gpu) {
            return false;
        }
        self.recovering_gpu = true;
        let profile = ProfileSettings::from_profile(&front.runtime.content.profile);
        self.gpu = None;
        match profile.map_err(|error| error.to_string()).and_then(|profile| {
            WindowRenderer::new(ctx, &self.render_settings, profile).map_err(|error| error.to_string())
        }) {
            Ok(gpu) => self.gpu = Some(gpu),
            Err(error) => self.fail(ctx, error),
        }
        true
    }

    /// The error that ended the run, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The exit code for [`Self::error`].
    pub fn error_code(&self) -> u8 {
        self.error_code
    }

    /// Frames presented.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn exit_code(&self) -> u8 {
        self.exit_code
    }

    fn fail(&mut self, ctx: &mut WindowContext<'_>, message: String) {
        tracing::error!("{message}");
        if self.error.is_none() {
            self.error = Some(message);
        }
        ctx.exit();
    }

    /// The manual-test bindings, by physical key (so they sit in the same place on every layout).
    fn test_binding(&mut self, ctx: &mut WindowContext<'_>, key: KeyCode) {
        let exclusive = |w, h| WindowMode::Exclusive {
            monitor: MonitorChoice::Current,
            video_mode: VideoModeRequest {
                size: PixelSize::new(w, h),
                refresh_millihertz: None,
            },
        };
        let mode = match key {
            KeyCode::F1 => Some(WindowMode::Windowed {
                size: Some(PixelSize::new(1280, 720)),
            }),
            KeyCode::F2 => Some(WindowMode::Windowed {
                size: Some(PixelSize::new(1600, 900)),
            }),
            KeyCode::F3 => Some(WindowMode::Borderless {
                monitor: MonitorChoice::Current,
            }),
            KeyCode::F4 => Some(exclusive(1280, 720)),
            KeyCode::F5 => Some(exclusive(1920, 1080)),
            _ => None,
        };
        if let Some(mode) = mode {
            let planned = ctx.set_mode(&mode);
            println!("[mode] requested {mode:?} -> {:?}", planned.plan);
            for warning in planned.warnings {
                println!("[mode] warning: {warning}");
            }
            return;
        }
        match key {
            KeyCode::F6 => {
                self.text_input = !self.text_input;
                ctx.set_text_input(self.text_input);
                if self.text_input {
                    let size = ctx.size();
                    let area = PixelRect {
                        x: i32::try_from(size.width / 2).unwrap_or(0),
                        y: i32::try_from(size.height / 2).unwrap_or(0),
                        width: 2,
                        height: 24,
                    };
                    ctx.set_ime_cursor_area(area);
                    println!(
                        "[text] text input ON; IME cursor area at {},{} (window centre)",
                        area.x, area.y
                    );
                } else {
                    println!("[text] text input OFF");
                }
            }
            KeyCode::F7 => {
                self.cursor_step = (self.cursor_step + 1) % 3;
                let mode = match self.cursor_step {
                    1 => CursorMode::Hidden,
                    2 => match ctx.create_cursor(&test_cursor()) {
                        Ok(handle) => CursorMode::Custom(handle),
                        Err(e) => {
                            println!("[cursor] custom cursor failed: {e}");
                            CursorMode::Os(CursorShape::Crosshair)
                        }
                    },
                    _ => CursorMode::Os(CursorShape::Default),
                };
                println!("[cursor] {mode:?}");
                ctx.set_cursor(&mode);
            }
            KeyCode::F8 => {
                self.grab = match self.grab {
                    CursorGrab::None => CursorGrab::Confined,
                    CursorGrab::Confined => CursorGrab::Locked,
                    CursorGrab::Locked => CursorGrab::None,
                };
                let used = ctx.set_cursor_grab(self.grab);
                println!("[cursor] grab requested {:?}, in effect {used:?}", self.grab);
            }
            KeyCode::F9 => self.clipboard_round_trip(),
            _ => {}
        }
    }

    fn clipboard_round_trip(&mut self) {
        if self.clipboard.is_none() {
            match Clipboard::new() {
                Ok(c) => self.clipboard = Some(c),
                Err(e) => {
                    println!("[clipboard] unavailable: {e}");
                    return;
                }
            }
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        match clipboard.paste_text() {
            Ok(text) => println!("[clipboard] pasted {text:?}"),
            Err(e) => println!("[clipboard] paste failed: {e}"),
        }
        match clipboard.copy_text("Crescent Siege clipboard test") {
            Ok(()) => println!("[clipboard] copied \"Crescent Siege clipboard test\""),
            Err(e) => println!("[clipboard] copy failed: {e}"),
        }
    }
}

/// A 16x16 crosshair cursor with its hot spot in the middle.
fn test_cursor() -> CursorImage {
    let (w, h) = (16u32, 16u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let on = x == 7 || y == 7;
            rgba.extend_from_slice(if on { &[255, 200, 0, 255] } else { &[0, 0, 0, 0] });
        }
    }
    CursorImage {
        image: RgbaImage {
            rgba,
            width: w,
            height: h,
        },
        hotspot_x: 7,
        hotspot_y: 7,
    }
}

impl App for ClientApp {
    /// SET-039, Q-1659, Q-1663: the stored display values or the schema defaults, with a schema-default
    /// `video.resolution` sized for `video.monitor`'s monitor (else the primary) now, so a first start opens at the
    /// size [`Display::start`] keeps.
    fn initial_mode(
        &mut self,
        monitors: &[MonitorInfo],
        capabilities: DisplayCapabilities,
    ) -> Option<WindowMode> {
        let startup = self.startup.as_ref()?;
        Some(initial_window_on(&startup.settings.store, monitors, capabilities))
    }

    fn started(&mut self, ctx: &mut WindowContext<'_>) {
        self.started_at = monotonic_now();
        let Some(mut startup) = self.startup.take() else {
            return;
        };
        // A smoke or input-log run with no content, realm or stub probes the window and the renderer only: it opens
        // no audio output and loads no front end.
        let probe = startup.stub.is_none()
            && !startup.settings.names_content()
            && (self.smoke_test.is_some() || self.input_log);
        let mut trace = std::mem::take(&mut startup.trace);
        let start = || -> Result<_> {
            let fallback = Profile::defaults(&profile_schema()?, &engine_tables()?);
            let mut sizes = PresentSizes::default();
            // ENG-130, SET-039: nothing before the window opens the release or the profile, so the window has the
            // stored display values or the schema defaults; the loading context moves it once to the profile's.
            let (display, notice) = Display::start(
                &mut startup.settings.store,
                None,
                &mut WindowDisplay::new(ctx, None, &mut sizes),
                monotonic_now(),
            )?;
            let profile = ProfileSettings::from_profile(&fallback)?;
            trace.record(StartupStep::Window);
            let started = start_after_window(
                WindowSteps {
                    ctx: &mut *ctx,
                    render_settings: &self.render_settings,
                    profile,
                    startup,
                    fallback,
                    display,
                    notice,
                    probe,
                },
                &mut trace,
            )?;
            Ok((started, profile))
        };
        match start() {
            Ok(((gpu, tasks, loaded), opened_with)) => {
                self.gpu = Some(gpu);
                self.tasks = Some(tasks);
                match loaded {
                    Loaded::Front(front) => {
                        // The GPU device opened before the profile loaded, with the engine's render options; a
                        // profile that sets others reopens it before the first frame.
                        match ProfileSettings::from_profile(&front.runtime.content.profile) {
                            Ok(profile) if profile != opened_with => {
                                self.gpu = None;
                                match WindowRenderer::new(ctx, &self.render_settings, profile) {
                                    Ok(gpu) => self.gpu = Some(gpu),
                                    Err(error) => self.fail(ctx, error.to_string()),
                                }
                            }
                            Ok(_) => {}
                            Err(error) => self.fail(ctx, error.to_string()),
                        }
                        self.front = Some(*front);
                    }
                    Loaded::Probe(settings) => self.probe_settings = Some(*settings),
                }
            }
            Err(error) => {
                // PLAT-063: a flag the profile refuses stops the client as a bad flag before the window would.
                if let Some(error) = error.downcast_ref::<CliError>()
                    && error.code() == 3
                {
                    self.error_code = 3;
                    show_startup_error(&error.to_string());
                }
                self.fail(ctx, error.to_string());
            }
        }
    }

    fn event(&mut self, ctx: &mut WindowContext<'_>, event: PlatformEvent) {
        if let Some(front) = &mut self.front {
            match event {
                PlatformEvent::Input(event) if front.exit.is_none() => front.runtime.queue_input(event),
                PlatformEvent::Input(_) => {}
                PlatformEvent::Window(event) => {
                    if matches!(
                        event,
                        WindowEvent::Resized { .. } | WindowEvent::ScaleFactorChanged { .. }
                    ) {
                        front.resize_viewport(ctx);
                    }
                    front.events.push(event);
                }
            }
            return;
        }
        // Motion events would drown everything else; button events carry the position.
        let noisy = matches!(
            event,
            PlatformEvent::Input(InputEvent::CursorMoved(_) | InputEvent::RawMotion { .. })
        );
        if self.input_log && !noisy {
            println!("{event:?}");
        }
        match event {
            PlatformEvent::Window(WindowEvent::CloseRequested) => {
                tracing::info!("close requested");
                ctx.exit();
            }
            PlatformEvent::Window(WindowEvent::RenderingChanged { rendering }) => {
                tracing::info!(rendering, frames = self.frames, "rendering state changed");
            }
            PlatformEvent::Input(InputEvent::Key(key))
                if self.input_log && key.state == ButtonState::Pressed && !key.repeat =>
            {
                if let PhysicalKey::Code(code) = key.physical {
                    self.test_binding(ctx, code);
                }
            }
            _ => {}
        }
    }

    fn update(&mut self, ctx: &mut WindowContext<'_>) {
        if let Some(tasks) = &self.tasks {
            tasks.drain();
        }
        if let Some(settings) = &mut self.probe_settings {
            settings.store.poll();
        }
        let Some(gpu) = &mut self.gpu else { return };
        match gpu.poll_frame() {
            Ok(Some(outcome)) => {
                if outcome == FrameResult::Presented {
                    self.frames += 1;
                    self.recovering_gpu = false;
                }
                if let Some(front) = &mut self.front {
                    front.frame_complete(outcome, ctx);
                }
            }
            Ok(None) => {}
            Err(error) => {
                let device_failed = gpu.gpu().is_some_and(|device| !device.is_healthy());
                if self.recover_graphics(ctx, device_failed) {
                    tracing::warn!(%error, "reopening the renderer after a graphics failure");
                    return;
                }
                return self.fail(ctx, error.to_string());
            }
        }
        if self.smoke_test.is_some_and(|target| self.frames >= target) {
            tracing::info!(frames = self.frames, "smoke test done; closing the window");
            ctx.exit();
            return;
        }
        if self.smoke_test.is_some() && monotonic_now().saturating_sub(self.started_at) > SMOKE_TEST_TIMEOUT {
            let message = format!(
                "smoke test timed out after {}s with {} frames rendered",
                SMOKE_TEST_TIMEOUT.as_secs(),
                self.frames
            );
            self.fail(ctx, message);
            return;
        }
        if let Some(front) = &mut self.front
            && gpu.gpu().is_some()
        {
            let mut frame = WindowFrame {
                front,
                gpu,
                ctx,
                clipboard: &mut self.clipboard,
                error: None,
            };
            self.fixed_frame = self.frame_loop.run(&mut frame).fixed;
            if let Some(error) = frame.error {
                let device_failed = gpu.gpu().is_some_and(|device| !device.is_healthy());
                if self.recover_graphics(ctx, device_failed) {
                    tracing::warn!(%error, "reopening the renderer after a graphics failure");
                    return;
                }
                return self.fail(ctx, error.to_string());
            }
            front.runtime.record_frame_loop(&self.frame_loop.measure());
            if let Some(code) = front.exit_ready() {
                self.exit_code = code;
                ctx.exit();
            }
        }
    }

    fn render(&mut self, ctx: &mut WindowContext<'_>) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        if self.front.is_some() {
            if !self.fixed_frame {
                std::thread::sleep(gpu.retry_delay());
            }
            return;
        }
        let colour = if self.text_input { CLEAR_TEXT_INPUT } else { CLEAR };
        match gpu.request_frame(ctx, colour, |_, _| {}) {
            Ok(_) if !self.fixed_frame => std::thread::sleep(gpu.retry_delay()),
            Ok(_) => {}
            Err(e) => self.fail(ctx, e.to_string()),
        }
    }

    fn stopping(&mut self) {
        let mut stats_file = None;
        let saved = if let Some(front) = &mut self.front {
            front.runtime.quit();
            // ENG-122, ENG-131: no more lines are queued. Those queued stay with the pool, whose writing job has the
            // settings save's wait to start and the pool's quit to finish.
            stats_file = front.runtime.take_stats_file();
            let saved = front.save_settings();
            front.display.quitting(saved);
            saved
        } else if let Some(settings) = &mut self.probe_settings {
            settings.store.quit()
        } else {
            true
        };
        if !saved {
            tracing::warn!("settings were not saved before exit");
        }
        self.front = None;
        self.probe_settings = None;
        // ENG-131: once the settings are saved, queued tasks are cancelled and running ones get at most 2 s.
        if let Some(tasks) = self.tasks.take() {
            tasks.quit();
        }
        if let Some(file) = stats_file {
            file.report_unwritten();
        }
        // Closing the request channel lets the worker release its surface.
        self.gpu = None;
    }
}

/// ENG-130's steps once the window exists: the GPU device (REN-001), the audio output (AUD-001), the threads
/// (ENG-040), then the start-up loading context. [`ClientApp::started`] runs them on the window.
trait AfterWindow {
    type Gpu;
    type Audio;
    type Threads;
    type Loaded;

    fn gpu_device(&mut self) -> Result<Self::Gpu>;
    fn audio_output(&mut self) -> Self::Audio;
    fn threads(&mut self) -> Result<Self::Threads>;
    fn loading_context(self, audio: Self::Audio, threads: &Self::Threads) -> Result<Self::Loaded>;
}

/// Runs `steps` in ENG-130's order, recording each in `trace` as it is done.
fn start_after_window<S: AfterWindow>(
    mut steps: S,
    trace: &mut StartupTrace,
) -> Result<(S::Gpu, S::Threads, S::Loaded)> {
    let gpu = steps.gpu_device()?;
    trace.record(StartupStep::GpuDevice);
    let audio = steps.audio_output();
    trace.record(StartupStep::AudioOutput);
    let threads = steps.threads()?;
    trace.record(StartupStep::Threads);
    let loaded = steps.loading_context(audio, &threads)?;
    trace.record(StartupStep::LoadingContext);
    Ok((gpu, threads, loaded))
}

/// The audio output a front end plays through.
#[cfg(feature = "audio-device")]
type AudioOutput = RealtimeOutput<CpalBackend>;
/// A build without audio device support runs silent (AUD-001).
#[cfg(not(feature = "audio-device"))]
type AudioOutput = ();

/// AUD-001: the default output device, opened now; with none the client runs silent until one appears.
#[cfg(feature = "audio-device")]
fn open_audio_output() -> AudioOutput {
    let mut output = RealtimeOutput::new(CpalBackend::default());
    output.open();
    if let Some(error) = output.take_device_error() {
        tracing::debug!(%error, "audio output unavailable");
    }
    output
}

#[cfg(not(feature = "audio-device"))]
fn open_audio_output() -> AudioOutput {}

/// What the window's start-up loads: the front end, or a probe's settings alone.
enum Loaded {
    Front(Box<WindowFront>),
    Probe(Box<PreparedSettings>),
}

/// [`AfterWindow`] on the open window.
struct WindowSteps<'a, 'w> {
    ctx: &'a mut WindowContext<'w>,
    render_settings: &'a RenderSettings,
    profile: ProfileSettings,
    startup: Startup,
    fallback: Profile,
    display: Display,
    notice: Option<DisplayNotice>,
    probe: bool,
}

impl AfterWindow for WindowSteps<'_, '_> {
    type Gpu = WindowRenderer;
    type Audio = Option<AudioOutput>;
    type Threads = ClientTasks;
    type Loaded = Loaded;

    fn gpu_device(&mut self) -> Result<WindowRenderer> {
        Ok(WindowRenderer::new(self.ctx, self.render_settings, self.profile)?)
    }

    fn audio_output(&mut self) -> Option<AudioOutput> {
        (!self.probe).then(open_audio_output)
    }

    /// I/O the settings store and the display marker queued before now runs on the pool from here.
    fn threads(&mut self) -> Result<ClientTasks> {
        let tasks = ClientTasks::start(&self.startup.tasks, self.startup.assets)?;
        self.startup.settings.store.attach_tasks(&tasks.sender());
        self.display.attach_tasks(&tasks.sender());
        Ok(tasks)
    }

    /// GST-020: the release and the profile open here, then SET-039 moves the window once to the profile's display
    /// defaults, before the front end is built over them.
    fn loading_context(mut self, audio: Option<AudioOutput>, tasks: &ClientTasks) -> Result<Loaded> {
        let settings = &mut self.startup.settings;
        let Some(audio) = audio else {
            tracing::info!(language = %settings.language(), "selected client language");
            return Ok(Loaded::Probe(Box::new(self.startup.settings)));
        };
        let mut sizes = PresentSizes::default();
        let moved = settings.finish_loading(
            &mut self.display,
            &mut WindowDisplay::new(self.ctx, None, &mut sizes),
            monotonic_now(),
        )?;
        self.notice = self.notice.or(moved);
        tracing::info!(language = %settings.language(), "selected client language");
        Ok(Loaded::Front(Box::new(WindowFront::new(
            self.startup,
            self.fallback,
            self.ctx,
            self.display,
            self.notice,
            tasks,
            audio,
        )?)))
    }
}

/// The window supplies platform and render services; the shared runtime owns screen state.
struct WindowFront {
    runtime: FrontRuntime,
    source: Arc<Content>,
    /// ENG-085: the per-file hot reload of folder packages, in developer mode.
    #[cfg(feature = "dev")]
    hot_reload: Option<cs_client::hot_reload::HotReload>,
    crash_report: Option<PathBuf>,
    graphics: Option<FrontGraphics>,
    developer: bool,
    #[cfg(feature = "audio-device")]
    audio: RealtimeOutput<CpalBackend>,
    paths: Paths,
    events: Vec<WindowEvent>,
    display: Display,
    display_notice: Option<DisplayNotice>,
    sizes: PresentSizes,
    screenshots: Screenshots,
    /// `open_logs`, `open_screenshots` and `write_diagnostics` (SET-074), as pool jobs.
    folders: Folders,
    /// PLAT-062's `Effective Configuration` for `write_diagnostics`.
    effective_config: Arc<str>,
    /// The worker pool, for the scenes' loads (ENG-042).
    tasks: TaskSender,
    /// The asset manager, which the hosted scenes' short sounds load through (ENG-050).
    assets: cs_engine::assets::manager::AssetManager,
    submitted_screenshot: bool,
    screenshot_line: Option<(String, Duration)>,
    cursor: Option<DisplayedCursor>,
    hardware_cursors: Vec<CursorHandle>,
    grab: Option<CursorGrab>,
    submitted: Option<PresentedFront>,
    presented: Option<PresentedFront>,
    saved: Option<bool>,
    exit: Option<u8>,
    end_screen: Option<EndScreen>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayedCursor {
    Shape(cs_ui::CursorShape),
    Custom { id: usize, fallback: cs_ui::CursorShape },
}

#[derive(Debug, PartialEq)]
struct PresentedFront {
    screen: Screen,
    windows: Vec<String>,
    boxes: Vec<String>,
    scene_size: Option<PixelSize>,
    camera_aspect: Option<f32>,
    ui_viewport: [u32; 2],
    end: bool,
    cursor: Option<DisplayedCursor>,
    music: bool,
}

impl WindowFront {
    fn new(
        startup: Startup,
        fallback: Profile,
        ctx: &mut WindowContext<'_>,
        display: Display,
        display_notice: Option<DisplayNotice>,
        pool: &ClientTasks,
        audio: AudioOutput,
    ) -> Result<Self> {
        #[cfg(not(feature = "audio-device"))]
        let () = audio;
        let sender = pool.sender();
        let tasks = &sender;
        let assets = pool.assets();
        let Startup {
            settings,
            developer,
            stub,
            paths,
            crash_report,
            net,
            tasks: _,
            assets: _,
            frame_limits,
            loading_wait,
            reload_debounce,
            stats_file,
            presentation_seed,
            effective_config,
            trace: _,
        } = startup;
        #[cfg(not(feature = "dev"))]
        let _ = reload_debounce;
        let source = Arc::clone(&settings.source);
        // ENG-081, ENG-085: folder packages hot-reload in developer mode only; the watch starts before the content is
        // read, so edits made while it loads are seen.
        #[cfg(feature = "dev")]
        let hot_reload = cs_client::hot_reload::HotReload::start(
            developer,
            source.folder_roots(),
            reload_debounce,
            pool.sender(),
        );
        let content = settings.front_content(&fallback);
        let profile = content.as_ref().map_or(&fallback, |content| &content.profile);
        let size = ctx.size();
        let mut options = FrontOptions {
            startup: settings.startup.clone(),
            language: settings.language(),
            viewport: [size.width.max(1), size.height.max(1)],
            content_release: source.release_number(),
            release_hash: source.release_hash(),
            loading_wait,
            limits: frame_limits,
            ..FrontOptions::default()
        };
        let realm = settings.realm.as_ref();
        let transport = if stub.is_none() && options.startup.failure().is_none() && content.is_ok() {
            settings
                .installed_realm
                .or_else(|| realm.and_then(|id| installed_realm(&paths, id)))
        } else {
            None
        };
        let port: Box<dyn SessionPort> = if let Some(realm) = transport {
            let login = realm.login();
            let host = login.host.to_string();
            let tls = realm_tls(realm.tls_pins(), developer, &host)?;
            options.realm = realm.id().to_string();
            options.login_host = host;
            options.login_port = login.port.get();
            options.website = realm.website().map(ToString::to_string);
            Box::new(NetSessionPort::with_config(tls, net)?)
        } else if let Some(mut stub) = stub {
            stub.default_content_release(options.content_release, options.release_hash);
            Box::new(stub.into_port_with_assets(
                cs_profile::engine::front::character_slots(profile),
                profile.str("front.world_list.separator").unwrap_or_default(),
                |item| {
                    content
                        .as_ref()
                        .map_or_else(|_| Vec::new(), |content| content.item_slots(item))
                },
                |asset| cs_client::front::stub::find_zone(content.as_ref().ok()?, asset),
            )?)
        } else {
            Box::new(UnavailableSession)
        };
        let screenshots = Screenshots::new(
            paths.screenshots().into(),
            realm.map_or("dev", |realm| realm.as_str()).to_owned(),
            tasks,
        );
        let mut runtime = FrontRuntime::new(options, fallback, content, port)?;
        runtime.set_presentation_seed(presentation_seed);
        runtime.install_settings_store(settings.store);
        // ENG-041, AUD-003: the splash sound and front-end music open and decode on the pool.
        runtime.install_sound_tasks(tasks.clone());
        // ENG-121: the statistics read the pool's figures.
        runtime.install_task_stats(tasks.clone());
        // ENG-130, PKG-081: a developer folder package's packed view is built here, in the loading context before the
        // first frame, so that the asset manager's resolves only look it up (ENG-052). With hot reload running, its
        // texture sources are built as developer previews, which hot reload then encodes in full in the background
        // (ENG-087, Q-1699); without, there is nothing to replace a preview, so they get the package's encode.
        #[cfg(feature = "dev")]
        source.build_packed(hot_reload.is_some());
        // ENG-050, ENG-052: the asset manager loads from this content; its results are applied at F3. With the pool,
        // the splash sound and front-end music become its streamed entries and the loaded layouts hold their sounds
        // there (ENG-053, Q-1654, Q-1656).
        assets.set_source(Arc::clone(&source) as Arc<dyn cs_engine::assets::manager::AssetSource>);
        runtime.install_assets(assets.clone());
        if developer && let Some(path) = stats_file {
            runtime.install_stats_file(cs_client::stats::file::StatsFile::create(path, tasks));
        }
        if let Some(realm) = realm {
            let realm = paths.for_realm(realm)?;
            runtime.install_symbol_directories(realm.settings(), realm.cache());
        } else {
            runtime.install_symbol_directories(&paths.settings().join("_dev"), &paths.cache().join("_dev"));
        }
        tracing::debug!(viewport = ?runtime.ui.windows.viewport(), "front viewport initialized");
        // The cursors' and the icon's textures are compiled assets: a folder package's are read from its packed view.
        let (cursor_map, hardware_cursors) = load_system_cursors(
            &runtime.content.profile.front_data().cursors,
            &source.compiled_assets(),
            |pixels, [hotspot_x, hotspot_y]| {
                ctx.create_cursor(&CursorImage {
                    image: RgbaImage {
                        width: pixels.width,
                        height: pixels.height,
                        rgba: pixels.rgba,
                    },
                    hotspot_x,
                    hotspot_y,
                })
            },
            |image, error| tracing::warn!(asset = %image.asset, %error, "using the OS shape for a refused custom cursor"),
        )?;
        runtime.cursor = cursor_map;
        // PLAT-013: the icon is set once the profile loads; a headless client has no window.
        apply_window_icon(&runtime.content.profile, &source.compiled_assets(), |image| {
            ctx.set_icon(Some(image))
        });
        let sound_source = Arc::clone(&source);
        // ENG-041, ENG-050, ENG-068: UI sounds are `sound` entries of the asset manager, read and decoded on the
        // pool; the mixer starts them from the F3 that readies them, or drops them past `engine.sound_late_max`.
        let sounds = cs_engine::sounds::PooledSounds::new(
            tasks.clone(),
            Arc::new(move |id: &str| {
                sound_source
                    .read(id, cs_formats::audio::MAX_FILE_BYTES)
                    .map(Arc::from)
                    .map_err(io::Error::other)
            }),
        )
        .managed(assets.clone());
        runtime.install_ui_sounds(Box::new(sounds));
        Ok(Self {
            runtime,
            source,
            #[cfg(feature = "dev")]
            hot_reload,
            crash_report,
            graphics: None,
            developer,
            #[cfg(feature = "audio-device")]
            audio,
            paths,
            events: Vec::new(),
            display,
            display_notice,
            sizes: PresentSizes::default(),
            screenshots,
            folders: Folders::new(tasks, diagnostics::file_manager()),
            effective_config: effective_config.into(),
            tasks: tasks.clone(),
            assets,
            submitted_screenshot: false,
            screenshot_line: None,
            cursor: None,
            hardware_cursors,
            grab: None,
            submitted: None,
            presented: None,
            saved: None,
            exit: None,
            end_screen: None,
        })
    }

    /// F3 (ENG-085, ENG-086): submits a `high` check of each folder package file that settled since the last frame,
    /// and applies the checks that came back: the asset manager and the packed view through the hot reload, the rest
    /// here, by the changed kind.
    #[cfg(feature = "dev")]
    fn hot_reload(&mut self) -> Result<()> {
        let Some(reload) = &mut self.hot_reload else {
            return Ok(());
        };
        let rescan = reload.poll();
        let mut applied = reload.apply(&self.assets, &self.source);
        applied.rescan |= rescan;
        // A change or a whole reload let a refused build of the folder package go: it is built again on a worker, not
        // on this thread, and the asset manager's loads fail with `missing` until it is.
        if self.source.start_packed_rebuild() {
            let source = Arc::clone(&self.source);
            // Hot reload runs here: the texture sources are previews it then encodes in full (Q-1699).
            let stage = cs_engine::tasks::Stage::read(0, move || {
                source.build_packed(true);
                cs_engine::tasks::Next::done(())
            });
            let task = cs_engine::tasks::Task::new(
                cs_client::hot_reload::OWNER,
                cs_engine::tasks::TaskClass::High,
                "build the folder package".to_owned(),
                stage,
            )
            .detached();
            if let Err(error) = self.tasks.submit(task) {
                tracing::warn!(%error, "could not build the folder package again; restart to load it");
            }
        }
        if applied.is_empty() {
            return Ok(());
        }
        if applied.rescan {
            // The watch lost events: the whole folder package is read again, as before per-file reload.
            tracing::info!("reloading all developer content after the watch lost events");
            self.source.reload_packed_folder()?;
            self.runtime.reload_folder_ui(self.source.as_ref())?;
            if let Some(mut graphics) = self.graphics.take() {
                graphics.scene.release_folder_scene(&mut self.runtime);
            }
            return Ok(());
        }
        if applied.strings || applied.layouts {
            // STR-004, LAY-002: the next draw has the new strings; the front end's layouts are read again (ENG-086's
            // rebuilt windows are phase 2).
            self.runtime.reload_folder_ui(self.source.as_ref())?;
        }
        if applied.fonts {
            // ENG-086: the next draw uses the changed font, with the glyph caches cleared.
            self.runtime.reload_folder_fonts(self.source.as_ref())?;
            self.runtime.controls.text.clear_glyphs();
            if let Some(graphics) = &mut self.graphics {
                graphics.ui.reset_glyph_cache();
            }
        }
        if applied.rebuild_scene {
            // Meshes and characters' pieces: the loaded scene goes, and is built again from the packed view.
            if let Some(mut graphics) = self.graphics.take() {
                graphics.scene.release_folder_scene(&mut self.runtime);
            }
            return Ok(());
        }
        if let Some(graphics) = &mut self.graphics {
            if let Some(packed) = applied.packed {
                graphics.scene.replace_resolver(packed);
            }
            for id in &applied.forgotten {
                graphics.textures.remove(id.as_str());
                graphics.cache.forget(id);
                graphics.scene.forget_texture(id);
            }
            for id in &applied.textures {
                graphics.cache.reload(id);
                graphics.scene.reload_texture(id);
            }
        }
        Ok(())
    }

    fn frame_complete(&mut self, result: FrameResult, ctx: &mut WindowContext<'_>) {
        let submitted_size = self.sizes.submitted.take();
        if result == FrameResult::Presented {
            self.sizes.presented = submitted_size;
            if self.submitted_screenshot {
                self.screenshots.presented();
            }
        }
        self.submitted_screenshot = false;
        if let Some(presented) = self.submitted.take()
            && result == FrameResult::Presented
        {
            if presented.end
                && let Some(screen) = &mut self.end_screen
            {
                screen.presented(monotonic_now());
            }
            if self.presented.as_ref() != Some(&presented) {
                if presented.screen == Screen::Startup {
                    self.show_startup_box_without_layout(ctx);
                } else if self
                    .presented
                    .as_ref()
                    .is_none_or(|previous| previous.screen != presented.screen)
                    && let Some(name) = self
                        .crash_report
                        .as_deref()
                        .and_then(|path| path.file_name())
                        .and_then(std::ffi::OsStr::to_str)
                {
                    self.runtime.offer_crash_report(name);
                }
                tracing::debug!(
                    screen = presented.screen.name(),
                    windows = ?presented.windows,
                    boxes = ?presented.boxes,
                    scene = presented.scene_size.is_some(),
                    cursor = ?presented.cursor,
                    music = presented.music,
                    viewport = ?presented.ui_viewport,
                    scene_size = ?presented.scene_size,
                    camera_aspect = ?presented.camera_aspect,
                    "front frame presented"
                );
                self.presented = Some(presented);
            }
        }
    }

    fn show_startup_box_without_layout(&mut self, ctx: &mut WindowContext<'_>) {
        let Some(posted) = self
            .runtime
            .ui
            .messages
            .focused()
            .filter(|message| message.tree.root().is_none())
        else {
            return;
        };
        let request = posted.request();
        let message = match request.role.as_str() {
            "startup.outdated" => {
                "The client or its content is out of date. Start the game from the launcher."
            }
            "startup.use_launcher" => "Start the game from the launcher.",
            "startup.invalid_data" => &request.text,
            _ => return,
        };
        ctx.set_title(message);
        if show_startup_error(message) {
            self.runtime.queue_action(ScreenAction::BoxAnswer {
                role: request.role.clone(),
                answer: BoxAnswer::Ok,
                text: None,
            });
        }
    }

    fn exit_ready(&self) -> Option<u8> {
        if self
            .end_screen
            .as_ref()
            .is_some_and(|screen| !screen.finished(monotonic_now()))
        {
            None
        } else {
            self.exit
        }
    }

    fn save_settings(&mut self) -> bool {
        *self
            .saved
            .get_or_insert_with(|| self.runtime.settings_store().quit())
    }

    fn commands(&mut self, ctx: &WindowContext<'_>, gpu: &WindowRenderer) {
        let visible = ctx.is_rendering();
        for command in self.runtime.take_commands() {
            match command {
                FrontCommand::SaveWorldGroup(group) => {
                    if let Err(error) = self
                        .runtime
                        .settings_store()
                        .commit("state.last_world_group", toml::Value::Integer(i64::from(group)))
                    {
                        tracing::warn!(%error, "world group setting was not saved");
                    }
                }
                FrontCommand::SaveHotkeys => {
                    if let Err(error) = self.runtime.settings_store().flush() {
                        tracing::warn!(%error, "hotkeys were not saved");
                    }
                }
                FrontCommand::SaveSettings => {
                    self.save_settings();
                }
                FrontCommand::OpenHomepage => {
                    use cs_platform::url::{UrlSource, open_url};
                    if let Some(website) = self.runtime.website()
                        && let Err(error) = open_url(website, UrlSource::RealmConfig, |_| false)
                    {
                        tracing::warn!(%error, "could not open the realm website");
                    }
                }
                FrontCommand::SettingsService(service) => self.settings_service(service, ctx, gpu),
                FrontCommand::ShowEndScreen if visible && self.runtime.screen() != Screen::Startup => {
                    self.end_screen = self.runtime.begin_end_screen();
                }
                FrontCommand::Exit(code) => self.exit = Some(code),
                FrontCommand::OpenOptions => tracing::debug!("no settings window was mapped to this trigger"),
                FrontCommand::OpenExitMenuOptions
                | FrontCommand::HideGameWindow
                | FrontCommand::ShowEndScreen => {}
            }
        }
    }

    /// SET-074. The frame thread captures the settings, statistics, time, the window's monitors and the running
    /// GPU adapter; folder creation, the rest of the report and the file manager run on the pool, and their
    /// failures are logged there.
    fn settings_service(&mut self, service: Service, ctx: &WindowContext<'_>, gpu: &WindowRenderer) {
        match service {
            Service::OpenLogs => self.folders.open(self.paths.logs().to_path_buf()),
            Service::OpenScreenshots => self.folders.open(self.paths.screenshots().to_path_buf()),
            Service::WriteDiagnostics => {
                // Captured only when the request is accepted: a refused one (a report is pending) captures nothing.
                self.folders.write_diagnostics(|| {
                    let effective_config = Arc::clone(&self.effective_config);
                    let captured = capture_report(ctx, gpu);
                    diagnostics::Request {
                        logs: self.paths.logs().to_path_buf(),
                        requested: diagnostics::local_now(),
                        report: Box::new(move || {
                            crate::diagnostics_report(&effective_config, Some(captured))
                        }),
                        settings: diagnostics::settings_section(self.runtime.settings_store()),
                        statistics: diagnostics::statistics_section(self.runtime.stats_snapshot()),
                    }
                });
            }
        }
    }

    fn resize_viewport(&mut self, ctx: &WindowContext<'_>) {
        let size = ctx.size();
        if size.is_empty() {
            return;
        }
        if let Some(graphics) = &mut self.graphics {
            graphics.scene.resize(size);
        }
        let choice = self
            .runtime
            .current_setting("ui.scale")
            .and_then(toml::Value::as_float);
        let scale = UiScale::resolve(choice, ctx.scale_factor());
        let viewport = [size.width, size.height];
        if self.runtime.ui.windows.viewport() != viewport || self.runtime.ui.windows.scale() != scale {
            self.runtime.resize_ui(viewport, scale);
        }
    }

    fn ui(
        &mut self,
        ctx: &mut WindowContext<'_>,
        clipboard: &mut Option<Clipboard>,
        gpu: &WindowRenderer,
    ) -> Result<()> {
        let fullscreen = !matches!(ctx.mode(), ModePlan::Windowed { .. });
        let held_cursor_motion = ctx.take_held_cursor_motion();
        let mut platform = WindowUi {
            ctx,
            clipboard,
            cursor: &mut self.cursor,
            hardware_cursors: &self.hardware_cursors,
        };
        let frame = self
            .runtime
            .run_ui_with_held_cursor_motion(&mut platform, held_cursor_motion);
        for event in std::mem::take(&mut self.events) {
            self.runtime.window_event(&event, fullscreen);
        }
        let drag_motion = match self.runtime.input.settings.drag_motion {
            InputDragMotion::Cursor => DragMotion::Cursor,
            InputDragMotion::Raw => DragMotion::Raw,
        };
        ctx.hold_cursor_with_motion(self.runtime.input.cursor_hold(), drag_motion);
        let now = monotonic_now();
        if self
            .runtime
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "screenshot")
        {
            self.screenshots
                .request(self.runtime.input.settings.screenshot_hide_ui, now);
        }
        for event in frame.events {
            match event {
                UiEvent::BoxAnswered { role, answer, .. } if role == "settings.display_confirm" => {
                    let mut display = WindowDisplay::new(ctx, Some(gpu), &mut self.sizes);
                    let notices = self.display.answer(
                        self.runtime.settings_store(),
                        &mut display,
                        answer == BoxAnswer::Yes,
                        now,
                    );
                    for notice in notices {
                        self.runtime.display_notice(notice);
                    }
                }
                UiEvent::BoxAnswered { role, answer, .. } if role == CRASH_OFFER => {
                    if answer_crash_offer(&mut self.crash_report, answer) {
                        self.settings_service(Service::OpenLogs, ctx, gpu);
                    }
                }
                event @ (UiEvent::PlaySound { .. } | UiEvent::PlayUiOneShot { .. }) => {
                    self.runtime.play_ui_sound(&event);
                }
                UiEvent::TextureHold { asset, held } => {
                    if !Scene::is_dynamic_ui_texture(&asset)
                        && let Some(graphics) = &mut self.graphics
                    {
                        if held {
                            // ENG-067: an opened window's textures are `high`.
                            graphics.hold_texture(&asset, TaskClass::High)?;
                        } else {
                            graphics.textures.remove(&asset);
                        }
                    }
                }
                _ => {}
            }
        }
        let edits = self.runtime.take_display_edits();
        if let Some(notice) = self.display.request(self.runtime.settings_store(), edits, now) {
            self.runtime.display_notice(notice);
        }
        Ok(())
    }

    fn recover_render_error(&mut self, ctx: &mut WindowContext<'_>, retry_device: bool) -> bool {
        let mut platform = WindowDisplay::new(ctx, None, &mut self.sizes);
        if let Some(notices) = self
            .display
            .renderer_failed(self.runtime.settings_store(), &mut platform)
        {
            self.runtime.display_notice(DisplayNotice::CloseConfirmation);
            for notice in notices {
                self.runtime.display_notice(notice);
            }
        } else if !retry_device {
            return false;
        }
        self.runtime.controls.text.clear_glyphs();
        if let Some(mut graphics) = self.graphics.take() {
            graphics.scene.release_select(&mut self.runtime);
            graphics.ui.reset_glyph_cache();
        }
        self.submitted = None;
        self.submitted_screenshot = false;
        true
    }

    fn display_tick(&mut self, ctx: &mut WindowContext<'_>, gpu: &WindowRenderer) {
        let now = monotonic_now();
        let mut platform = WindowDisplay::new(ctx, Some(gpu), &mut self.sizes);
        for notice in self.display_notice.take().into_iter().chain(self.display.tick(
            self.runtime.settings_store(),
            &mut platform,
            now,
        )) {
            self.runtime.display_notice(notice);
        }
        if let Some(seconds) = self.display.confirmation_seconds()
            && !self
                .runtime
                .ui
                .messages
                .visible()
                .any(|box_| box_.request().role == "settings.display_confirm")
        {
            self.runtime.display_notice(DisplayNotice::Confirm(seconds));
        }
        while let Some(result) = self.screenshots.take_result() {
            if self.runtime.screen() != Screen::World {
                continue;
            }
            use cs_formats::strings::format::Value::Text;
            let line = match &result {
                Ok(file) => self
                    .runtime
                    .settings_information("settings.screenshot_saved", &[("file", Text(file))]),
                Err(_) => self
                    .runtime
                    .settings_information("settings.screenshot_failed", &[("file", Text(""))]),
            };
            if let Some(line) = line {
                self.screenshot_line = Some((line, now + Duration::from_secs(5)));
            }
        }
    }

    fn play_audio(&mut self, time: FrameTime) {
        #[cfg(feature = "audio-device")]
        {
            self.audio
                .service(self.runtime.mixer(), Duration::from_secs_f32(time.dt));
            if let Some(error) = self.audio.take_device_error() {
                tracing::debug!(%error, "audio output unavailable");
            }
        }
        #[cfg(not(feature = "audio-device"))]
        self.runtime.step(FrameStep::Audio, time);
        if let Some((sound, error)) = self.runtime.mixer().take_stream_error() {
            tracing::warn!(sound, %error, "audio stream failed");
        }
    }
}

struct FrontGraphics {
    scene: Scene,
    ui: UiRenderer,
    cache: TextureCache,
    /// The class the cache's texture requests have (ENG-067), set by the request site.
    classes: RequestClasses,
    /// The UI textures held, each raised to the most urgent class it was held with (ENG-067).
    textures: HeldTextures,
}

impl FrontGraphics {
    fn new(
        source: Arc<Content>,
        renderer: &WindowRenderer,
        runtime: &FrontRuntime,
        size: PixelSize,
        developer: bool,
        tasks: &TaskSender,
        assets: &cs_engine::assets::manager::AssetManager,
    ) -> Result<Self> {
        let gpu = renderer.gpu().ok_or("front renderer has no GPU")?;
        let options = renderer.options();
        // ENG-050, ENG-060: the UI's textures are `texture` entries of the asset manager, read through its release,
        // charged their GPU bytes, kept for their keep time and freed when released. ENG-067: an opened window's
        // textures are `high`; icons and other UI textures `normal`.
        let reads = ReadFailures::default();
        let texture_source: Arc<dyn AssetSource> = Arc::clone(&source) as Arc<dyn AssetSource>;
        let mut cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                color_pipeline: options.color_pipeline,
                ..Default::default()
            },
            texture_reader(texture_source, reads.clone(), assets.read_limit()),
        )?;
        let ledger = ManagedTextures::new(assets.clone(), TaskClass::Normal, reads);
        let classes = ledger.classes();
        cache.set_ledger(Box::new(ledger));
        let mut graphics = Self {
            scene: Scene::new(Arc::clone(&source), gpu, options, size, |key| {
                runtime.current_setting(key)
            })?,
            ui: UiRenderer::with_developer_placeholders(gpu, options, developer)?,
            cache,
            classes,
            textures: HeldTextures::default(),
        };
        graphics.scene.attach_tasks(tasks.clone());
        // ENG-100: the scenes' generators take the seed the HUD and the entities do.
        graphics.scene.set_presentation_seed(runtime.presentation_seed());
        // ENG-050: the hosted world's and character-selection scene's short sounds load through the asset manager.
        graphics.scene.attach_assets(assets.clone());
        for id in runtime.content.loading_texture_requests() {
            // ENG-067: the loading windows' textures, held from start-up, are a window's: `high`.
            graphics.hold_texture(id, TaskClass::High)?;
        }
        Ok(graphics)
    }

    /// Holds the UI texture `id` as `class`: requested as `class` when it is not held yet, and requested again when
    /// it was held with a less urgent class, so a window holding an icon the draw list held as `normal` raises its
    /// entry to `high` (ENG-067).
    fn hold_texture(&mut self, id: &str, class: TaskClass) -> Result<()> {
        self.textures.hold(&mut self.cache, &self.classes, id, class)?;
        Ok(())
    }
}

/// PLAT-062's window and device parts of `write_diagnostics`' report (SET-074), captured on the frame thread: the
/// window's monitors and the adapter the renderer runs on, rather than a fresh probe on the worker.
fn capture_report(ctx: &WindowContext<'_>, gpu: &WindowRenderer) -> crate::Captured {
    crate::Captured {
        monitors: Ok(ctx.monitors()),
        gpu: gpu
            .gpu()
            .map(GpuDevice::adapter_summary)
            .ok_or_else(|| "the renderer has no GPU device open".to_owned()),
    }
}

struct WindowFrame<'a, 'window> {
    front: &'a mut WindowFront,
    gpu: &'a mut WindowRenderer,
    ctx: &'a mut WindowContext<'window>,
    clipboard: &'a mut Option<Clipboard>,
    error: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl WindowFrame<'_, '_> {
    fn step_front(&mut self, step: FrameStep, time: FrameTime) {
        if let Some(graphics) = &self.front.graphics {
            graphics.scene.step_front(&mut self.front.runtime, step, time);
        } else {
            self.front.runtime.step(step, time);
        }
    }

    fn upload_textures(&mut self) -> Result<()> {
        let graphics = match &mut self.front.graphics {
            Some(graphics) => graphics,
            slot => slot.insert(FrontGraphics::new(
                Arc::clone(&self.front.source),
                self.gpu,
                &self.front.runtime,
                self.ctx.size(),
                self.front.developer,
                &self.front.tasks,
                &self.front.assets,
            )?),
        };
        // ENG-067 (Q-2279): the textures of the windows open when the world first shows are `blocking` on the first
        // loading screen after `EnterWorld`, which waits for them at phase `effects`.
        let world_windows = self.front.runtime.take_world_window_textures();
        if !world_windows.is_empty() {
            let mut held = Vec::with_capacity(world_windows.len());
            for id in &world_windows {
                if graphics.hold_texture(id, TaskClass::Blocking).is_ok()
                    && let Some(texture) = graphics.textures.get(id)
                {
                    held.push((texture.clone(), 1));
                }
            }
            self.front.runtime.wait_for_world_windows(held);
        }
        // ENG-121: this host uploads to a GPU, so F10 records the frame's upload bytes, 0 when it uploads nothing; a
        // headless client never does, and shows none (Q-1653).
        self.front.runtime.count_uploads();
        if self.front.runtime.stats_gauges_due() {
            let counts = graphics.cache.counts();
            // One total across the UI texture cache and the world's texture and mesh caches (Q-1653).
            let pending = graphics
                .cache
                .upload_pending_bytes()
                .saturating_add(graphics.scene.upload_pending_bytes());
            self.front.runtime.record_stats_gauges(Gauges {
                textures: Some(EntryCounts {
                    loading: counts.loading,
                    ready: counts.ready,
                    failed: counts.failed,
                }),
                upload_pending: Some(u64::try_from(pending).unwrap_or(u64::MAX)),
                gpu_memory: self
                    .gpu
                    .gpu()
                    .and_then(|gpu| gpu.device().generate_allocator_report())
                    .map(|report| report.total_allocated_bytes),
            });
        }
        // The front end's own cache draws, after F3's loop, from the frame's one upload budget, which the world's
        // caches then share at F6: REN-003's in play, `engine.upload_loading_mib` in a loading context (ENG-048,
        // Q-1650).
        // F10's statistics read what the whole frame uploaded (ENG-121, Q-1653), including what the cache wrote
        // outside the budget since the last frame.
        let frame = self.front.runtime.frame_upload();
        frame.count_outside(graphics.cache.take_unbudgeted_bytes());
        let uploaded = graphics.cache.upload_frame_within(frame)?;
        if uploaded != 0 {
            // Texture writes are deferred by wgpu until a submission. F9 may be
            // suspended by the window system while this frame still applies uploads.
            let gpu = self.gpu.gpu().ok_or("front renderer has no GPU")?;
            gpu.queue().submit([]);
        }
        Ok(())
    }

    fn tick_scene(&mut self) -> Result<()> {
        if let Some(graphics) = &mut self.front.graphics {
            graphics.scene.tick(&mut self.front.runtime)?;
        }
        Ok(())
    }

    fn render(&mut self, time: FrameTime) -> Result<()> {
        self.gpu.set_vsync(self.front.runtime.player_pacing().vsync);
        if !self.gpu.can_request_frame(self.ctx) {
            return Ok(());
        }
        let Some(graphics) = &mut self.front.graphics else {
            return Ok(());
        };
        let runtime = &mut self.front.runtime;
        // REN-051: starts the device's pass timer, and takes the frames it has read back since the last frame.
        if let Some(timer) = self.gpu.gpu().and_then(GpuDevice::pass_timer) {
            runtime.record_gpu_passes(timer);
        }
        let mut draw = UiDrawList::default();
        let backdrop = if let Some(end) = &self.front.end_screen {
            let FrontGraphics {
                cache,
                classes,
                textures,
                ..
            } = graphics;
            let prepared = end.draw(runtime, &mut draw, |asset| {
                // ENG-067: the end screen's backdrop is its window's texture: `high`.
                if textures.hold(cache, classes, asset, TaskClass::High).is_err() {
                    return cs_render::texture::LoadState::Failed;
                }
                textures
                    .get(asset)
                    .map_or(cs_render::texture::LoadState::Failed, TextureAsset::state)
            })?;
            if !prepared {
                return Ok(());
            }
            0xff00_0000
        } else {
            runtime.draw_ui_with_loading_textures(&mut draw, |id| {
                graphics
                    .textures
                    .get(id)
                    .is_some_and(|asset| asset.state() != LoadState::Loading)
            });
            if runtime.screen() == Screen::World
                && !runtime.arena_lobby_active()
                && let Some((line, expires)) = &self.front.screenshot_line
                && monotonic_now() < *expires
            {
                let scale = runtime.ui.windows.scale().factor() as f32;
                runtime.controls.draw_information(
                    &mut draw,
                    line,
                    [12.0 * scale, self.ctx.size().height as f32 - 32.0 * scale],
                    scale,
                )?;
            }
            // SET-071: over every window and message box, beneath the image cursor.
            runtime.draw_stats_overlay(&mut draw)?;
            runtime.backdrop()
        };
        let preview = if self.front.end_screen.is_some() {
            None
        } else {
            graphics.scene.prepare_dynamic_ui(runtime, &mut draw)?;
            graphics.scene.inventory_preview(runtime)?
        };
        let character_ranges = if self.front.end_screen.is_none()
            && runtime.screen() == Screen::World
            && !runtime.scene_active()
        {
            graphics.scene.draw_world_text(runtime, &mut draw)
        } else {
            BTreeMap::new()
        };
        for id in draw.quads.iter().filter_map(|quad| quad.texture.asset_id()) {
            if id != cs_client::items::preview::TEXTURE && !Scene::is_dynamic_ui_texture(id) {
                // ENG-067: icons and other UI textures the draw list names are `normal`.
                let _ = graphics.hold_texture(id, TaskClass::Normal);
            }
        }
        let size = self.ctx.size();
        let mut ui = graphics.ui.prepare_with_textures(size, &draw, |id| {
            if id == cs_client::items::preview::TEXTURE {
                return cs_client::items::preview::area_model_ui_view(preview.clone())
                    .unwrap_or(UiTextureView::Pending);
            }
            graphics.scene.dynamic_ui_view(id).unwrap_or_else(|| {
                graphics.textures.get(id).map_or(UiTextureView::Pending, |asset| {
                    UiTextureView::from_asset(asset, time.now)
                })
            })
        })?;
        ui.set_character_ranges(character_ranges);
        let scene = if self.front.end_screen.is_some() {
            None
        } else {
            graphics.scene.prepare_with_categories(runtime, false, &ui)?
        };
        if let Some(scene) = &scene {
            let stats = scene.stats();
            runtime.record_render_stats(RenderFigures {
                draw_calls: stats.draw_calls,
                triangles: stats.triangles,
                characters_by_lod: stats.characters_by_lod,
                sorted_dropped: stats.sorted_primitives_dropped,
            });
        }
        let [a, r, g, b] = backdrop.to_be_bytes().map(|channel| f64::from(channel) / 255.0);
        let presented = PresentedFront {
            screen: runtime.screen(),
            windows: runtime
                .ui
                .windows
                .visible()
                .map(|(_, window)| window.name().to_owned())
                .collect(),
            boxes: runtime
                .ui
                .messages
                .visible()
                .map(|message| message.request().role.clone())
                .collect(),
            scene_size: scene.as_ref().map(|scene| scene.size()),
            camera_aspect: scene.as_ref().map(|scene| scene.camera_aspect()),
            ui_viewport: runtime.ui.windows.viewport(),
            end: self.front.end_screen.is_some(),
            cursor: self.front.cursor,
            music: runtime.front_music_playing(),
        };
        let screenshot = self.front.screenshots.next_frame();
        let capturing = screenshot.is_some();
        if self.gpu.request_frame_with_screenshot(
            self.ctx,
            self.gpu
                .options()
                .color_pipeline
                .decode_clear(Color { r, g, b, a }),
            move |pass, _| {
                if let Some(scene) = scene {
                    scene.present(pass);
                }
            },
            Some(ui),
            screenshot,
        )? {
            self.front.submitted = Some(presented);
            self.front.submitted_screenshot = capturing;
            self.front.sizes.submitted = Some(size);
        }
        Ok(())
    }
}

impl FrameHost for WindowFrame<'_, '_> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        if self.error.is_some() {
            return;
        }
        if self.front.exit.is_some() {
            if !self.ctx.is_rendering()
                && self
                    .front
                    .end_screen
                    .as_ref()
                    .is_some_and(|screen| !screen.is_presented())
            {
                self.front.end_screen = None;
            }
            if self.front.end_screen.is_some() {
                self.error = match step {
                    // The front runtime's F1 is not run here, so the frame's upload budget starts here (ENG-048).
                    FrameStep::Begin => {
                        self.front.runtime.begin_upload_frame();
                        Ok(())
                    }
                    FrameStep::Completions => self.upload_textures(),
                    FrameStep::Render => self.render(time),
                    _ => Ok(()),
                }
                .err();
            }
            return;
        }
        match step {
            FrameStep::Begin => {
                self.step_front(step, time);
                self.front.display_tick(self.ctx, self.gpu);
                self.front.resize_viewport(self.ctx);
                let fullscreen = !matches!(self.ctx.mode(), ModePlan::Windowed { .. });
                let grab = self.front.runtime.input.settings.confine_cursor.grab(fullscreen);
                if self.front.grab != Some(grab) {
                    self.ctx.set_cursor_grab(grab);
                    self.front.grab = Some(grab);
                }
            }
            FrameStep::Completions => {
                self.front.runtime.step(step, time);
                #[cfg(feature = "dev")]
                if let Err(error) = self.front.hot_reload() {
                    tracing::warn!(%error, "could not reload developer content");
                }
                self.error = self.upload_textures().err();
            }
            FrameStep::Network => self.step_front(step, time),
            FrameStep::Ui => {
                if let Some(graphics) = &mut self.front.graphics
                    && let Some(asset) = self.front.runtime.pending_story_backdrop()
                {
                    let asset = asset.to_owned();
                    // ENG-067: the story window's backdrop is its window's texture: `high`.
                    let texture = graphics
                        .hold_texture(&asset, TaskClass::High)
                        .ok()
                        .and_then(|()| graphics.textures.get(&asset));
                    let status = texture.map_or(LoadState::Failed, TextureAsset::state);
                    let size = texture
                        .filter(|_| status == LoadState::Ready)
                        .map_or([1; 2], |texture| {
                            let extent = texture.view_at(time.now).texture().size();
                            [extent.width, extent.height]
                        });
                    self.front.runtime.story_backdrop_state(status, size);
                }
                self.error = self.front.ui(self.ctx, self.clipboard, self.gpu).err();
            }
            FrameStep::Screen => {
                self.front.runtime.step(step, time);
                self.error = self.tick_scene().err();
            }
            FrameStep::Audio => self.front.play_audio(time),
            FrameStep::Send => {
                self.front.runtime.step(step, time);
                self.front.commands(self.ctx, self.gpu);
            }
            FrameStep::Render => {
                if self.front.exit.is_none() || self.front.end_screen.is_some() {
                    self.error = self.render(time).err();
                }
            }
            _ => self.front.runtime.step(step, time),
        }
    }

    fn minimised(&self) -> bool {
        !self.ctx.is_rendering()
    }

    fn focused(&self) -> bool {
        self.ctx.has_focus()
    }

    fn in_play(&self) -> bool {
        self.front.runtime.in_play()
    }

    fn player_pacing(&self) -> cs_engine::pacing::PlayerPacing {
        self.front.runtime.player_pacing()
    }

    fn wait_present(&mut self, max: Duration) {
        self.gpu.wait_frame(max);
    }
}

struct WindowUi<'a, 'window> {
    ctx: &'a mut WindowContext<'window>,
    clipboard: &'a mut Option<Clipboard>,
    cursor: &'a mut Option<DisplayedCursor>,
    hardware_cursors: &'a [CursorHandle],
}

fn clipboard(clipboard: &mut Option<Clipboard>) -> Option<&mut Clipboard> {
    if clipboard.is_none() {
        match Clipboard::new() {
            Ok(connected) => *clipboard = Some(connected),
            Err(error) => warn_clipboard_once(&error),
        }
    }
    clipboard.as_mut()
}

/// Logs the first clipboard failure of the session as a warning (PLAT-050). Later ones repeat it, so they stay quiet.
fn warn_clipboard_once(error: &cs_platform::clipboard::ClipboardError) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(%error, "clipboard unavailable");
    }
}

impl UiPlatform for WindowUi<'_, '_> {
    fn window_focused(&self) -> bool {
        self.ctx.has_focus() && self.ctx.is_rendering()
    }

    fn request_attention(&mut self) {
        self.ctx.request_attention();
    }

    fn set_ime_allowed(&mut self, allowed: bool) {
        self.ctx.set_text_input(allowed);
    }

    fn set_ime_purpose(&mut self, purpose: ImePurpose) {
        self.ctx.set_ime_password(purpose == ImePurpose::Password);
    }

    fn set_ime_cursor_area(&mut self, [x, y, right, bottom]: cs_formats::layout::Rect) {
        self.ctx.set_ime_cursor_area(PixelRect {
            x,
            y,
            width: right.saturating_sub(x).max(1) as u32,
            height: bottom.saturating_sub(y).max(1) as u32,
        });
    }

    fn clipboard_text(&mut self) -> Option<String> {
        match clipboard(self.clipboard)?.paste_text() {
            Ok(text) => Some(text),
            Err(cs_platform::clipboard::ClipboardError::Empty) => None,
            Err(error) => {
                warn_clipboard_once(&error);
                None
            }
        }
    }

    fn set_clipboard_text(&mut self, text: &str) {
        if let Some(clipboard) = clipboard(self.clipboard) {
            let _ = clipboard.copy_text(text);
        }
    }

    fn set_cursor_shape(&mut self, shape: cs_ui::CursorShape) {
        let shown = DisplayedCursor::Shape(shape);
        if *self.cursor != Some(shown) {
            let mode = os_cursor_shape(shape).map_or(CursorMode::Hidden, CursorMode::Os);
            self.ctx.set_cursor(&mode);
            *self.cursor = Some(shown);
        }
    }

    fn set_custom_cursor(&mut self, id: usize, fallback: cs_ui::CursorShape) {
        let Some(handle) = self.hardware_cursors.get(id) else {
            self.set_cursor_shape(fallback);
            return;
        };
        let shown = DisplayedCursor::Custom { id, fallback };
        if *self.cursor != Some(shown) {
            self.ctx
                .set_custom_cursor(handle, os_cursor_shape(fallback).unwrap_or_default());
            *self.cursor = Some(shown);
        }
    }
}

fn os_cursor_shape(shape: cs_ui::CursorShape) -> Option<CursorShape> {
    use cs_ui::CursorShape as Ui;
    Some(match shape {
        Ui::Default => CursorShape::Default,
        Ui::Pointer => CursorShape::Pointer,
        Ui::Text => CursorShape::Text,
        Ui::Crosshair => CursorShape::Crosshair,
        Ui::Move => CursorShape::Move,
        Ui::Wait => CursorShape::Wait,
        Ui::Progress => CursorShape::Progress,
        Ui::Help => CursorShape::Help,
        Ui::NotAllowed => CursorShape::NotAllowed,
        Ui::Grab => CursorShape::Grab,
        Ui::Grabbing => CursorShape::Grabbing,
        Ui::ResizeHorizontal => CursorShape::ResizeHorizontal,
        Ui::ResizeVertical => CursorShape::ResizeVertical,
        Ui::ResizeDiagonalNeSw => CursorShape::ResizeDiagonalNeSw,
        Ui::ResizeDiagonalNwSe => CursorShape::ResizeDiagonalNwSe,
        Ui::ZoomIn => CursorShape::ZoomIn,
        Ui::ZoomOut => CursorShape::ZoomOut,
        Ui::Hidden => return None,
    })
}

fn installed_realm(paths: &Paths, id: &cs_platform::paths::RealmId) -> Option<cs_pack_core::Realm> {
    let paths = paths.for_realm(id).ok()?;
    match cs_pack_core::Realm::read(paths.settings().join("realm.csrealm"), false) {
        Ok(realm) if realm.id().as_str() == id.as_str() => Some(realm),
        Err(cs_pack_core::RealmError::Io(error)) if error.kind() == io::ErrorKind::NotFound => None,
        _ => {
            tracing::debug!(realm = id.as_str(), "could not use installed realm file");
            None
        }
    }
}

/// The installed realm did not supply a login endpoint.
struct UnavailableSession;

impl SessionPort for UnavailableSession {
    fn connect(
        &mut self,
        _role: SessionRole,
        _host: &str,
        _port: u16,
    ) -> std::result::Result<(), SessionError> {
        Err(SessionError("live sessions are unavailable".into()))
    }

    fn send(&mut self, _role: SessionRole, _message: ClientMessage) -> std::result::Result<(), SessionError> {
        Err(SessionError("live sessions are unavailable".into()))
    }

    fn close(&mut self, _role: SessionRole) {}

    fn poll(&mut self) -> Option<SessionEvent> {
        None
    }
}

/// The role of SET-076's Yes/No box offering a crash report from an earlier run.
const CRASH_OFFER: &str = "settings.crash_found";

/// SET-076: either answer to the offer creates `<report>.seen`, so the player is asked once; Yes asks for the logs
/// folder. The report itself is left as it is (SET-077). Returns whether to open the logs folder.
fn answer_crash_offer(report: &mut Option<PathBuf>, answer: BoxAnswer) -> bool {
    let Some(report) = report.take() else {
        return false;
    };
    if let Err(error) = cs_platform::crash::mark_shown(&report) {
        tracing::warn!(%error, "could not mark crash report as offered");
    }
    answer == BoxAnswer::Yes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steps that do nothing but note what each was given.
    #[derive(Default)]
    struct FakeSteps {
        gpu_failure: bool,
    }

    impl AfterWindow for FakeSteps {
        type Gpu = &'static str;
        type Audio = &'static str;
        type Threads = &'static str;
        type Loaded = (&'static str, &'static str);

        fn gpu_device(&mut self) -> Result<&'static str> {
            if self.gpu_failure {
                return Err("no adapter".into());
            }
            Ok("device")
        }

        fn audio_output(&mut self) -> &'static str {
            "output"
        }

        fn threads(&mut self) -> Result<&'static str> {
            Ok("pool")
        }

        fn loading_context(self, audio: &'static str, threads: &&'static str) -> Result<Self::Loaded> {
            Ok((audio, threads))
        }
    }

    struct NoPlatform;

    impl UiPlatform for NoPlatform {
        fn set_ime_allowed(&mut self, _allowed: bool) {}
        fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _rect: cs_formats::layout::Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _text: &str) {}
        fn set_cursor_shape(&mut self, _shape: cs_ui::CursorShape) {}
    }

    /// A front end on its login screen, with the fixture's message box layout.
    fn login_front() -> FrontRuntime {
        use cs_testdata::front::login as fixture;
        let source = fixture::source(false, false).unwrap();
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let (profile, _) = cs_engine::assets::load_item_profile(&source, &schema, &tables).unwrap();
        let content =
            cs_client::front::roles::FrontContent::load(profile.profile().clone(), &source).unwrap();
        let options = FrontOptions {
            loading_wait: Duration::ZERO,
            startup: cs_client::front::StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            ..FrontOptions::default()
        };
        let port = StubConfig::default().into_port(3, "|").unwrap();
        let mut front = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            Ok(content),
            Box::new(port),
        )
        .unwrap();
        let mut clock = FrameLoop::new(
            cs_engine::clock::FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
            true,
        );
        for _ in 0..200 {
            if front.screen() == Screen::Login {
                break;
            }
            clock.run(&mut front);
        }
        assert_eq!(front.screen(), Screen::Login);
        front
    }

    /// T-SET-13 (SET-076, SET-077) in process: the offer is a Yes/No box naming the report; clicking an answer
    /// reports it in the UI frame; either answer creates `<report>.seen` (asked once), Yes alone asks for the logs
    /// folder, and the report itself is kept.
    #[test]
    fn t_set_13_offer_box_yes_opens_the_logs_folder_and_either_answer_marks_the_report_seen() {
        const NAME: &str = "crash-20261208-101010.txt";
        for answer in [BoxAnswer::Yes, BoxAnswer::No] {
            let dir = tempfile::tempdir().unwrap();
            let report = dir.path().join(NAME);
            let text = "=== Crescent Siege Crash Report ===\nsynthetic report\n";
            std::fs::write(&report, text).unwrap();
            let mut offered = cs_platform::crash::newest_unoffered_report(dir.path()).unwrap();
            assert_eq!(offered.as_deref(), Some(report.as_path()));

            let mut front = login_front();
            front.offer_crash_report(NAME);
            let posted = front.ui.messages.focused().expect("the offer box");
            assert_eq!(posted.request().role, CRASH_OFFER);
            assert!(posted.request().text.contains(NAME), "{}", posted.request().text);
            assert!(posted.has_answer(BoxAnswer::Yes) && posted.has_answer(BoxAnswer::No));
            let button = if answer == BoxAnswer::Yes { "yes" } else { "no" };
            let tree = &posted.tree;
            let [l, t, r, b] = tree.node(tree.find([button]).unwrap()).unwrap().rect;
            let position = cs_platform::input::CursorPosition {
                x: f64::from(l + r) / 2.0,
                y: f64::from(t + b) / 2.0,
            };
            let mut events = Vec::new();
            for state in [ButtonState::Pressed, ButtonState::Released] {
                front.queue_input(InputEvent::CursorMoved(position));
                front.queue_input(InputEvent::MouseButton {
                    button: cs_platform::input::MouseButton::Left,
                    state,
                    position,
                    synthetic: false,
                });
                events.extend(front.run_ui(&mut NoPlatform).events);
            }
            let answered: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    UiEvent::BoxAnswered { role, answer, .. } if role == CRASH_OFFER => Some(*answer),
                    _ => None,
                })
                .collect();
            assert_eq!(answered, [answer]);
            assert!(
                !front
                    .ui
                    .messages
                    .visible()
                    .any(|message| message.request().role == CRASH_OFFER)
            );

            assert_eq!(answer_crash_offer(&mut offered, answer), answer == BoxAnswer::Yes);
            assert!(offered.is_none());
            let mut seen = report.clone().into_os_string();
            seen.push(".seen");
            assert!(
                std::path::Path::new(&seen).exists(),
                "{answer:?}: the report is marked seen"
            );
            assert!(report.exists(), "{answer:?}: SET-077 keeps the report");
            assert_eq!(std::fs::read_to_string(&report).unwrap(), text);
            assert_eq!(
                cs_platform::crash::newest_unoffered_report(dir.path()).unwrap(),
                None
            );
            // Asked once: a later answer does nothing.
            assert!(!answer_crash_offer(&mut offered, BoxAnswer::Yes));
        }
    }

    /// ENG-130: once the window exists, the windowed client opens the GPU device, then the audio output, then starts
    /// the threads, then builds the loading context with both; a step that fails stops the rest.
    #[test]
    fn eng_130_after_the_window_come_gpu_audio_threads_then_loading() {
        let mut trace = StartupTrace::default();
        let (gpu, threads, loaded) = start_after_window(FakeSteps::default(), &mut trace).unwrap();
        assert_eq!((gpu, threads, loaded), ("device", "pool", ("output", "pool")));
        assert_eq!(
            trace.steps(),
            [
                StartupStep::GpuDevice,
                StartupStep::AudioOutput,
                StartupStep::Threads,
                StartupStep::LoadingContext,
            ]
        );

        let mut trace = StartupTrace::default();
        let failed = start_after_window(FakeSteps { gpu_failure: true }, &mut trace);
        assert_eq!(failed.unwrap_err().to_string(), "no adapter");
        assert!(trace.steps().is_empty());
    }
}
