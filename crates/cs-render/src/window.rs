//! Swap-chain integration and frame pacing (REN-002, PLAT-011/012/041).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::Duration;

use cs_platform::clock::{FrameRateCap, monotonic_now};
use cs_platform::screenshot::{ScreenshotCopy, ScreenshotReadback, SubmittedScreenshot};
use cs_platform::window::{PixelSize, SharedRenderTarget, WindowContext};

use crate::colour::{DisplayPass, SceneTarget};
use crate::device::new_instance;
use crate::timing::FrameQueries;
use crate::{GpuDevice, ProfileSettings, RenderError, RenderOptions, RenderSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameResult {
    Presented,
    Skipped,
}

/// Window metrics for scene and UI draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameInfo {
    pub size: PixelSize,
    pub scale_factor: f64,
}

type Draw = Box<dyn FnOnce(&mut wgpu::RenderPass<'_>, FrameInfo) + Send>;

/// An optional readback of the next successful presentation.
pub struct FrameScreenshot {
    pub hide_ui: bool,
    pub submit: Box<dyn FnOnce(std::io::Result<SubmittedScreenshot>) + Send>,
}

impl std::fmt::Debug for FrameScreenshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrameScreenshot")
            .field("hide_ui", &self.hide_ui)
            .finish_non_exhaustive()
    }
}

struct FrameRequest {
    info: FrameInfo,
    clear: wgpu::Color,
    draw: Draw,
    replacement: Option<wgpu::Surface<'static>>,
    ui: Option<crate::ui::PreparedUi>,
    screenshot: Option<FrameScreenshot>,
    require_idle_queue: bool,
    vsync: bool,
}

struct CompletedFrame {
    result: FrameResult,
    surface_lost: bool,
}

enum RenderEvent {
    Ready(GpuDevice),
    Frame(CompletedFrame),
}

/// Window renderer with one outstanding frame request. Surface creation runs on the window thread.
/// A worker opens the device and handles acquisition, reconfiguration, GPU submission and presentation.
#[derive(Debug)]
pub struct WindowRenderer {
    instance: wgpu::Instance,
    gpu: Option<GpuDevice>,
    options: RenderOptions,
    requests: SyncSender<FrameRequest>,
    completed: Receiver<Result<RenderEvent, RenderError>>,
    pending: bool,
    surface_lost: bool,
    /// A completion or failure taken by [`Self::wait_frame`], handed out by the next [`Self::poll_frame`].
    waited: Option<Result<FrameResult, RenderError>>,
    vsync: bool,
    cap: FrameRateCap,
    last_requested: Option<Duration>,
    /// The render thread owns the surface; it is joined on drop so the surface and device are released
    /// before the window and the display connection go away (some drivers corrupt memory otherwise).
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for WindowRenderer {
    fn drop(&mut self) {
        // Close the request channel so the worker's loop ends, then wait for it to drop the surface.
        let (closed, _) = mpsc::sync_channel(1);
        drop(std::mem::replace(&mut self.requests, closed));
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("the render thread panicked while shutting down");
        }
    }
}

impl WindowRenderer {
    pub fn new(
        window: &WindowContext<'_>,
        settings: &RenderSettings,
        profile: ProfileSettings,
    ) -> Result<Self, RenderError> {
        let target = window.render_target();
        let instance = new_instance(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
            target.clone(),
        )))?;
        let surface = create_surface(&instance, target)?;
        let options = settings.render_options(profile);
        let vsync = settings.vsync;
        let worker_instance = instance.clone();
        let (requests, input) = mpsc::sync_channel(1);
        let (output, completed) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("cs-render".into())
            .spawn(move || {
                let renderer = GpuDevice::open(&worker_instance, Some(&surface))
                    .and_then(|gpu| SurfaceRenderer::new(surface, &gpu, options, vsync));
                let mut renderer = match renderer {
                    Ok(renderer) => renderer,
                    Err(error) => {
                        let _ = output.send(Err(error));
                        return;
                    }
                };
                if output.send(Ok(RenderEvent::Ready(renderer.gpu.clone()))).is_err() {
                    return;
                }
                for request in input {
                    let result = renderer.render(request).map(RenderEvent::Frame);
                    let fatal = result.is_err();
                    if output.send(result).is_err() || fatal {
                        break;
                    }
                }
            })
            .map_err(RenderError::RenderThread)?;
        Ok(Self {
            instance,
            gpu: None,
            options,
            requests,
            completed,
            pending: false,
            surface_lost: false,
            waited: None,
            vsync,
            cap: settings.fps_cap,
            last_requested: None,
            worker: Some(worker),
        })
    }

    /// The GPU becomes available after polling renderer startup.
    pub fn gpu(&self) -> Option<&GpuDevice> {
        self.gpu.as_ref()
    }

    pub fn options(&self) -> RenderOptions {
        self.options
    }

    /// Validates a prospective surface size while the display mode is still unchanged.
    pub fn check_display_size(&self, size: PixelSize) -> Result<(), RenderError> {
        self.gpu.as_ref().map_or(Ok(()), |gpu| gpu.check_size(size))
    }

    /// Whether the caller can prepare resources for a new frame without replacing an in-flight frame.
    pub fn can_request_frame(&self, window: &WindowContext<'_>) -> bool {
        window.is_rendering()
            && !window.size().is_empty()
            && self.gpu.is_some()
            && !self.pending
            && self.cap_delay(monotonic_now()).is_none()
    }

    /// Checks device startup or takes a completed frame without waiting for the render thread.
    pub fn poll_frame(&mut self) -> Result<Option<FrameResult>, RenderError> {
        if let Some(result) = self.waited.take() {
            return result.map(Some);
        }
        match self.completed.try_recv() {
            Ok(event) => self.receive(event),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(RenderError::RenderThreadDisconnected),
        }
    }

    /// Waits at most `max` for the outstanding frame to be presented, so that vertical sync paces the frame
    /// loop (ENG-030, ENG-032). The completion stays for the next [`Self::poll_frame`]; an error is reported there.
    pub fn wait_frame(&mut self, max: Duration) {
        if !self.pending || self.waited.is_some() {
            return;
        }
        if let Ok(event) = self.completed.recv_timeout(max) {
            self.waited = self.receive(event).transpose();
        }
    }

    fn receive(
        &mut self,
        event: Result<RenderEvent, RenderError>,
    ) -> Result<Option<FrameResult>, RenderError> {
        match event {
            Ok(RenderEvent::Ready(gpu)) => {
                self.gpu = Some(gpu);
                Ok(None)
            }
            Ok(RenderEvent::Frame(completed)) => {
                self.pending = false;
                self.surface_lost = completed.surface_lost;
                Ok(Some(completed.result))
            }
            Err(error) => Err(error),
        }
    }

    /// Vertical sync for the next frame requested; the present mode changes with it (ENG-030, ENG-141).
    pub fn set_vsync(&mut self, vsync: bool) {
        self.vsync = vsync;
    }

    /// Requests a frame if visible, within the frame cap, and ready for new work.
    /// Call [`Self::poll_frame`] to collect completion before requesting another frame.
    pub fn request_frame(
        &mut self,
        window: &WindowContext<'_>,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>, FrameInfo) + Send + 'static,
    ) -> Result<bool, RenderError> {
        self.request(window, clear, draw, None, None, true)
    }

    /// Requests a client frame with UI and an optional screenshot. Background uploads
    /// may already be queued when the previous presentation finishes.
    pub fn request_frame_with_screenshot(
        &mut self,
        window: &WindowContext<'_>,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>, FrameInfo) + Send + 'static,
        ui: Option<crate::ui::PreparedUi>,
        screenshot: Option<FrameScreenshot>,
    ) -> Result<bool, RenderError> {
        self.request(window, clear, draw, ui, screenshot, false)
    }

    fn request(
        &mut self,
        window: &WindowContext<'_>,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>, FrameInfo) + Send + 'static,
        ui: Option<crate::ui::PreparedUi>,
        screenshot: Option<FrameScreenshot>,
        require_idle_queue: bool,
    ) -> Result<bool, RenderError> {
        if !self.can_request_frame(window) {
            return Ok(false);
        }
        let size = window.size();
        let now = monotonic_now();
        let replacement = if self.surface_lost {
            Some(create_surface(&self.instance, window.render_target())?)
        } else {
            None
        };
        self.requests
            .try_send(FrameRequest {
                info: FrameInfo {
                    size,
                    scale_factor: window.scale_factor(),
                },
                clear,
                draw: Box::new(draw),
                replacement,
                ui,
                screenshot,
                require_idle_queue,
                vsync: self.vsync,
            })
            .map_err(|_| RenderError::RenderThreadDisconnected)?;
        self.last_requested = Some(now);
        self.pending = true;
        Ok(true)
    }

    /// Suggested short pause before polling from a continuous redraw loop.
    pub fn retry_delay(&self) -> Duration {
        if self.gpu.is_none() || self.pending {
            Duration::from_millis(1)
        } else {
            self.cap_delay(monotonic_now())
                .unwrap_or_default()
                .min(Duration::from_millis(8))
        }
    }

    fn cap_delay(&self, now: Duration) -> Option<Duration> {
        self.last_requested
            .and_then(|last| self.cap.remaining_sleep(now.saturating_sub(last)))
    }
}

fn create_surface(
    instance: &wgpu::Instance,
    target: SharedRenderTarget,
) -> Result<wgpu::Surface<'static>, RenderError> {
    // wgpu may retain the source window until the surface is dropped.
    Ok(instance.create_surface(target)?)
}

fn present_mode(vsync: bool) -> wgpu::PresentMode {
    if vsync {
        wgpu::PresentMode::Fifo
    } else {
        wgpu::PresentMode::AutoNoVsync
    }
}

struct SurfaceRenderer {
    surface: Option<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    gpu: GpuDevice,
    display: DisplayPass,
    scene: Option<SceneTarget>,
    reconfigure: bool,
    frame_complete: Arc<AtomicBool>,
}

impl SurfaceRenderer {
    fn new(
        surface: wgpu::Surface<'static>,
        gpu: &GpuDevice,
        options: RenderOptions,
        vsync: bool,
    ) -> Result<Self, RenderError> {
        let caps = surface.get_capabilities(gpu.adapter());
        let format = options
            .color_pipeline
            .surface_format(&caps.formats)
            .ok_or(RenderError::SurfaceFormat)?;
        let mut config = surface
            .get_default_config(gpu.adapter(), 1, 1)
            .ok_or(RenderError::SurfaceFormat)?;
        config.format = format;
        config.present_mode = present_mode(vsync);
        config.desired_maximum_frame_latency = 1;
        let display = DisplayPass::new(gpu, options, format)?;
        Ok(Self {
            surface: Some(surface),
            config,
            gpu: gpu.clone(),
            display,
            scene: None,
            reconfigure: true,
            frame_complete: Arc::new(AtomicBool::new(true)),
        })
    }

    fn render(&mut self, mut request: FrameRequest) -> Result<CompletedFrame, RenderError> {
        const SKIPPED: CompletedFrame = CompletedFrame {
            result: FrameResult::Skipped,
            surface_lost: false,
        };

        if let Some(surface) = request.replacement.take() {
            self.surface = Some(surface);
            self.reconfigure = true;
        }
        let present_mode = present_mode(request.vsync);
        if self.config.present_mode != present_mode {
            self.config.present_mode = present_mode;
            self.reconfigure = true;
        }
        let surface = self.surface.as_ref().ok_or(RenderError::SurfaceValidation)?;
        let device = self.gpu.device();
        // Bound presentation work without letting a stream of later uploads starve the next frame.
        let idle = device.poll(wgpu::PollType::Poll)?.is_queue_empty();
        self.gpu.check_health()?;
        if !self.frame_complete.load(Ordering::Relaxed) || (request.require_idle_queue && !idle) {
            return Ok(SKIPPED);
        }
        let size = request.info.size;
        self.gpu.check_size(size)?;
        if (self.config.width, self.config.height) != (size.width, size.height) || self.scene.is_none() {
            self.config.width = size.width;
            self.config.height = size.height;
            self.scene = Some(self.display.target(device, size));
            self.reconfigure = true;
        }
        if self.reconfigure {
            surface.configure(device, &self.config);
            self.gpu.check_health()?;
            self.reconfigure = false;
            tracing::debug!(?size, scale_factor = request.info.scale_factor, format = ?self.config.format,
                present_mode = ?self.config.present_mode, "surface configured");
        }

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                self.reconfigure = true;
                frame
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(SKIPPED);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.reconfigure = true;
                return Ok(SKIPPED);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                tracing::warn!("GPU surface lost; requesting a replacement");
                self.surface = None;
                return Ok(CompletedFrame {
                    surface_lost: true,
                    ..SKIPPED
                });
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err(RenderError::SurfaceValidation),
        };
        let scene = self.scene.as_ref().ok_or(RenderError::SurfaceValidation)?;
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("window frame"),
        });
        // REN-051: frames with a screenshot draw the screen UI in a pass of its own and are not timed.
        let mut live = self
            .gpu
            .running_pass_timer()
            .and_then(|live| live.frame(request.screenshot.is_none()));
        let readback = encode_frame(
            &self.display,
            scene,
            device,
            &mut encoder,
            &view,
            self.config.format,
            (request, live.as_ref()),
        );
        if let Some(live) = &mut live {
            live.resolve(&mut encoder);
        }
        let commands = encoder.finish();
        self.frame_complete.store(false, Ordering::Relaxed);
        let complete = Arc::clone(&self.frame_complete);
        commands.on_submitted_work_done(move || complete.store(true, Ordering::Relaxed));
        let submission = self.gpu.queue().submit([commands]);
        self.gpu.queue().present(frame);
        self.gpu.check_health()?;
        if let Some(live) = live {
            live.submitted();
        }
        if let Some((screenshot, copy)) = readback {
            (screenshot.submit)(copy.map(|copy| copy.submitted(submission)));
        }
        Ok(CompletedFrame {
            result: FrameResult::Presented,
            surface_lost: false,
        })
    }
}

type EncodedScreenshot = (FrameScreenshot, std::io::Result<ScreenshotReadback>);

fn encode_frame(
    display: &DisplayPass,
    scene: &SceneTarget,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    format: wgpu::TextureFormat,
    (request, live): (FrameRequest, Option<&FrameQueries>),
) -> Option<EncodedScreenshot> {
    let capture = request.screenshot.map(|shot| {
        let copy = ScreenshotCopy::new(device, request.info.size, format);
        (shot, copy)
    });
    let before_ui = capture
        .as_ref()
        .is_some_and(|(shot, copy)| shot.hide_ui && copy.is_ok());
    let draw_ui = |pass: &mut wgpu::RenderPass<'_>| {
        if let Some(ui) = &request.ui {
            ui.draw(pass);
        }
    };
    display.encode_scene(
        encoder,
        scene,
        wgpu::LoadOp::Clear(request.clear),
        before_ui,
        |pass| {
            (request.draw)(pass, request.info);
            if !before_ui {
                draw_ui(pass);
            }
        },
        (None, live.and_then(FrameQueries::scene_writes)),
    );
    if let Some((_, Ok(copy))) = &capture {
        display.encode_output(encoder, scene, &copy.view(), (None, None));
    }
    if before_ui {
        display.encode_scene(encoder, scene, wgpu::LoadOp::Load, false, draw_ui, (None, None));
    }
    display.encode_output(
        encoder,
        scene,
        view,
        (None, live.and_then(FrameQueries::display_writes)),
    );
    capture.map(|(shot, copy)| (shot, copy.map(|copy| copy.record(device, encoder))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "gpu")]
    use crate::{Brightness, Multisampling, ui::UiRenderer};
    #[cfg(feature = "gpu")]
    use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

    /// ENG-032, REN-002: the renderer owns the present mode, which follows vertical sync: FIFO with it, and a mode
    /// that does not wait for the display without it.
    #[test]
    fn eng_032_the_present_mode_follows_vertical_sync() {
        assert_eq!(present_mode(true), wgpu::PresentMode::Fifo);
        assert_eq!(present_mode(false), wgpu::PresentMode::AutoNoVsync);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn t_set_14_and_t_inp_14_bgra_readback_after_brightness_with_and_without_ui() {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(17, 9);
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let mut checked = false;
        for multisampling in [Multisampling::Off, Multisampling::X4] {
            let options = RenderOptions {
                multisampling,
                brightness: Brightness::new(2.0).unwrap(),
                ..Default::default()
            };
            let display = match DisplayPass::new(&gpu, options, format) {
                Err(RenderError::Multisampling { .. }) if checked => continue,
                display => display.unwrap(),
            };
            let device = gpu.device();
            let scene = display.target(device, size);
            let mut ui_renderer = UiRenderer::new(&gpu, options).unwrap();
            let colour = wgpu::Color {
                r: 0.5,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            };
            let ui = UiDrawList {
                quads: vec![UiQuad {
                    texture: UiTexture::Solid,
                    rect: [0.0, 0.0, 4.0, 4.0],
                    uv: [0.0; 4],
                    colour: 0xff00_ff00,
                    filter: UiFilter::Point,
                }],
                ..Default::default()
            };
            for hide_ui in [false, true] {
                let screen = ScreenshotCopy::new(device, size, format).unwrap();
                let mut encoder = device.create_command_encoder(&Default::default());
                let (_, result) = encode_frame(
                    &display,
                    &scene,
                    device,
                    &mut encoder,
                    &screen.view(),
                    format,
                    (
                        FrameRequest {
                            info: FrameInfo {
                                size,
                                scale_factor: 1.5,
                            },
                            clear: colour,
                            draw: Box::new(|_, _| {}),
                            replacement: None,
                            ui: Some(ui_renderer.prepare(size, &ui, |_| None).unwrap()),
                            screenshot: Some(FrameScreenshot {
                                hide_ui,
                                submit: Box::new(|_| {}),
                            }),
                            require_idle_queue: false,
                            vsync: true,
                        },
                        None,
                    ),
                )
                .unwrap();
                let rendered = screen.record(device, &mut encoder);
                let submission = gpu.queue().submit([encoder.finish()]);
                let (image, presented) = std::thread::spawn(move || {
                    (
                        result.unwrap().submitted(submission.clone()).read().unwrap(),
                        rendered.submitted(submission).read().unwrap(),
                    )
                })
                .join()
                .unwrap();
                assert_eq!(image.size, size);
                assert_eq!(image.rgb.len(), 17 * 9 * 3);
                // The brightness pass rounds 64 ± 1 differently on different adapters.
                let near = |got: &[u8], want: [u8; 3]| {
                    got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= 1)
                };
                let first = &image.rgb[..3];
                if hide_ui {
                    assert!(near(first, [64, 0, 0]), "{first:?}");
                } else {
                    assert_eq!(first, &[0, 255, 0]);
                }
                let last = &image.rgb[image.rgb.len() - 3..];
                assert!(near(last, [64, 0, 0]), "{last:?}");
                assert_eq!(&presented.rgb[..3], &[0, 255, 0]);
                if !hide_ui {
                    assert_eq!(image.rgb, presented.rgb);
                }
            }
            checked = true;
        }
        gpu.check_health().unwrap();
    }
}
