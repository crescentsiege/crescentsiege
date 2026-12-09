use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::epaint::ClippedPrimitive;
use egui_wgpu::{Renderer, ScreenDescriptor};
use wgpu::{CompositeAlphaMode, CurrentSurfaceTexture, PresentMode, SurfaceCapabilities, TextureFormat};
use winit::dpi::PhysicalSize;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

pub(super) struct GpuSurface {
    surface: Option<wgpu::Surface<'static>>,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    failed: Arc<AtomicBool>,
    format: TextureFormat,
    modes: SurfaceModes,
    configured_size: Option<PhysicalSize<u32>>,
    presented: bool,
}

pub(super) enum Frame {
    Ready(wgpu::SurfaceTexture),
    Retry,
    Skip,
}

impl GpuSurface {
    pub(super) fn open(display: OwnedDisplayHandle, window: &Arc<Window>) -> io::Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(display));
        desc.backends &= wgpu::Instance::enabled_backend_features();
        if desc.backends.is_empty() {
            return Err(io::Error::other(
                "no enabled wgpu backend matches the launcher configuration",
            ));
        }
        tracing::info!(backends = ?desc.backends, "creating launcher GPU surface");
        let instance = wgpu::Instance::new(desc);
        let surface = instance
            .create_surface(window.clone())
            .map_err(io::Error::other)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: wgpu::PowerPreference::from_env().unwrap_or_default(),
            ..Default::default()
        }))
        .map_err(io::Error::other)?;
        let info = adapter.get_info();
        tracing::info!(adapter = %info.name, backend = ?info.backend, driver = %info.driver,
            driver_info = %info.driver_info, "launcher GPU adapter selected");

        let caps = surface.get_capabilities(&adapter);
        let format = egui_wgpu::preferred_framebuffer_format(&caps.formats).map_err(io::Error::other)?;
        let modes = surface_modes(&caps)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("launcher GPU device"),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(io::Error::other)?;
        let failed = Arc::new(AtomicBool::new(false));
        let error_flag = failed.clone();
        device.on_uncaptured_error(Arc::new(move |error| log_gpu_error(&error_flag, &error)));
        let lost_flag = failed.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                lost_flag.store(true, Ordering::Relaxed);
                tracing::error!(?reason, %message, "launcher GPU device lost");
            }
        });
        let renderer = Renderer::new(&device, format, Default::default());
        check_gpu(&failed)?;
        Ok(Self {
            surface: Some(surface),
            instance,
            adapter,
            device,
            queue,
            renderer,
            failed,
            format,
            modes,
            configured_size: None,
            presented: false,
        })
    }

    pub(super) fn max_texture_side(&self) -> usize {
        self.device.limits().max_texture_dimension_2d as usize
    }

    /// Returns whether the surface is drawable at this physical size.
    pub(super) fn configure(&mut self, window: &Arc<Window>, size: PhysicalSize<u32>) -> io::Result<bool> {
        check_gpu(&self.failed)?;
        match surface_size(self.configured_size, size) {
            SurfaceSize::Zero => {
                self.configured_size = None;
                return Ok(false);
            }
            SurfaceSize::Unchanged => return Ok(true),
            SurfaceSize::Configure => {}
        }
        if size.width.max(size.height) > self.device.limits().max_texture_dimension_2d {
            return Err(io::Error::other(format!(
                "launcher surface size {size:?} exceeds the GPU limit"
            )));
        }
        if self.surface.is_none() {
            tracing::info!("recreating lost launcher surface");
            let surface = self
                .instance
                .create_surface(window.clone())
                .map_err(io::Error::other)?;
            let caps = surface.get_capabilities(&self.adapter);
            if !caps.formats.contains(&self.format) {
                return Err(io::Error::other(
                    "recreated surface no longer supports the launcher's format",
                ));
            }
            self.modes = surface_modes(&caps)?;
            self.surface = Some(surface);
        }
        let surface = self
            .surface
            .as_ref()
            .ok_or_else(|| io::Error::other("no launcher surface"))?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width,
            height: size.height,
            present_mode: self.modes.present,
            desired_maximum_frame_latency: 2,
            alpha_mode: self.modes.alpha,
            view_formats: Vec::new(),
        };
        tracing::info!(width = config.width, height = config.height, format = ?config.format,
            present_mode = ?config.present_mode, alpha_mode = ?config.alpha_mode, "configuring launcher surface");
        surface.configure(&self.device, &config);
        check_gpu(&self.failed)?;
        self.configured_size = Some(size);
        Ok(true)
    }

    pub(super) fn acquire(&mut self) -> io::Result<Frame> {
        if !self.presented {
            tracing::info!("acquiring first launcher frame");
        }
        self.device.poll(wgpu::PollType::Poll).map_err(io::Error::other)?;
        check_gpu(&self.failed)?;
        let surface = self
            .surface
            .as_ref()
            .ok_or_else(|| io::Error::other("no launcher surface"))?;
        let status = surface.get_current_texture();
        match acquire_status(&status)? {
            Acquire::Ready => {}
            Acquire::Reconfigure => self.configured_size = None,
            Acquire::Recreate => {
                self.configured_size = None;
                self.surface = None;
            }
            Acquire::Retry | Acquire::Skip => {}
        }
        match status {
            CurrentSurfaceTexture::Success(frame) | CurrentSurfaceTexture::Suboptimal(frame) => {
                Ok(Frame::Ready(frame))
            }
            CurrentSurfaceTexture::Occluded if self.presented => Ok(Frame::Skip),
            _ => Ok(Frame::Retry),
        }
    }

    pub(super) fn present(
        &mut self,
        window: &Window,
        frame: wgpu::SurfaceTexture,
        screen: &ScreenDescriptor,
        shapes: &[ClippedPrimitive],
        mut textures: egui::TexturesDelta,
    ) -> io::Result<()> {
        for (id, deltas) in textures.set.drain() {
            for delta in deltas {
                self.renderer
                    .update_texture(&self.device, &self.queue, id, &delta);
            }
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("launcher frame"),
            });
        let commands = self
            .renderer
            .update_buffers(&self.device, &self.queue, &mut encoder, shapes, screen);
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("launcher egui"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
        self.renderer.render(&mut pass.forget_lifetime(), shapes, screen);
        self.queue.submit(commands.into_iter().chain([encoder.finish()]));
        for id in textures.free.drain() {
            self.renderer.free_texture(&id);
        }
        check_gpu(&self.failed)?;
        window.pre_present_notify();
        self.queue.present(frame);
        check_gpu(&self.failed)?;
        if !self.presented {
            self.presented = true;
            let [width, height] = screen.size_in_pixels;
            tracing::info!(width, height, "first launcher frame presented");
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SurfaceSize {
    Zero,
    Unchanged,
    Configure,
}

fn surface_size(configured: Option<PhysicalSize<u32>>, size: PhysicalSize<u32>) -> SurfaceSize {
    if size.width == 0 || size.height == 0 {
        SurfaceSize::Zero
    } else if configured == Some(size) {
        SurfaceSize::Unchanged
    } else {
        SurfaceSize::Configure
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SurfaceModes {
    present: PresentMode,
    alpha: CompositeAlphaMode,
}

fn surface_modes(caps: &SurfaceCapabilities) -> io::Result<SurfaceModes> {
    let present = caps
        .present_modes
        .iter()
        .copied()
        .find(|mode| *mode == PresentMode::Fifo)
        .or_else(|| caps.present_modes.first().copied())
        .ok_or_else(|| io::Error::other("launcher surface has no supported present mode"))?;
    let alpha = caps
        .alpha_modes
        .iter()
        .copied()
        .find(|mode| *mode == CompositeAlphaMode::Opaque)
        .or_else(|| caps.alpha_modes.first().copied())
        .ok_or_else(|| io::Error::other("launcher surface has no supported alpha mode"))?;
    Ok(SurfaceModes { present, alpha })
}

#[derive(Debug, PartialEq, Eq)]
enum Acquire {
    Ready,
    Retry,
    Skip,
    Reconfigure,
    Recreate,
}

fn acquire_status(status: &CurrentSurfaceTexture) -> io::Result<Acquire> {
    use CurrentSurfaceTexture::{Lost, Occluded, Outdated, Suboptimal, Success, Timeout, Validation};
    let decision = match status {
        Success(_) => return Ok(Acquire::Ready),
        Occluded => Acquire::Skip,
        Validation => {
            tracing::error!(?status, "launcher surface acquisition failed");
            return Err(io::Error::other("launcher surface acquisition failed validation"));
        }
        Suboptimal(_) | Outdated => Acquire::Reconfigure,
        Lost => Acquire::Recreate,
        Timeout => Acquire::Retry,
    };
    if decision == Acquire::Skip {
        tracing::info!(?status, "launcher surface acquisition deferred");
    } else {
        tracing::warn!(?status, "launcher surface acquisition needs recovery");
    }
    Ok(decision)
}

fn log_gpu_error(failed: &AtomicBool, error: &wgpu::Error) {
    failed.store(true, Ordering::Relaxed);
    tracing::error!(%error, "uncaptured launcher GPU error");
}

fn check_gpu(failed: &AtomicBool) -> io::Result<()> {
    if failed.load(Ordering::Relaxed) {
        Err(io::Error::other("launcher GPU device failed"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_platform::log::{LogSettings, build_subscriber};

    #[test]
    fn lch_044_waits_for_a_nonzero_surface_size() {
        let size = PhysicalSize::new(960, 600);
        for zero in [
            PhysicalSize::new(0, 0),
            PhysicalSize::new(960, 0),
            PhysicalSize::new(0, 600),
        ] {
            assert_eq!(surface_size(None, zero), SurfaceSize::Zero);
            assert_eq!(surface_size(Some(size), zero), SurfaceSize::Zero);
        }
        assert_eq!(surface_size(None, size), SurfaceSize::Configure);
        assert_eq!(surface_size(Some(size), size), SurfaceSize::Unchanged);
        assert_eq!(
            surface_size(Some(size), PhysicalSize::new(720, 450)),
            SurfaceSize::Configure
        );
    }

    #[test]
    fn lch_041_selects_only_reported_surface_modes() {
        let mut caps = SurfaceCapabilities {
            present_modes: vec![PresentMode::Mailbox, PresentMode::Fifo],
            alpha_modes: vec![CompositeAlphaMode::PreMultiplied, CompositeAlphaMode::Opaque],
            ..Default::default()
        };
        assert_eq!(
            surface_modes(&caps).unwrap(),
            SurfaceModes {
                present: PresentMode::Fifo,
                alpha: CompositeAlphaMode::Opaque,
            }
        );
        caps.present_modes.pop();
        caps.alpha_modes.pop();
        assert_eq!(
            surface_modes(&caps).unwrap(),
            SurfaceModes {
                present: PresentMode::Mailbox,
                alpha: CompositeAlphaMode::PreMultiplied,
            }
        );
        caps.alpha_modes.clear();
        assert!(
            surface_modes(&caps)
                .unwrap_err()
                .to_string()
                .contains("alpha mode")
        );
        caps.present_modes.clear();
        assert!(
            surface_modes(&caps)
                .unwrap_err()
                .to_string()
                .contains("present mode")
        );
    }

    #[test]
    fn lch_044_surface_acquisition_reports_each_failure_and_selects_recovery() {
        // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::lch_044_surface_acquisition_reports_each_failure_and_selects_recovery"
        )) {
            return;
        }
        let (subscriber, log) = build_subscriber(&LogSettings {
            console: false,
            ..Default::default()
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            for (status, decision) in [
                (CurrentSurfaceTexture::Timeout, Acquire::Retry),
                (CurrentSurfaceTexture::Occluded, Acquire::Skip),
                (CurrentSurfaceTexture::Outdated, Acquire::Reconfigure),
                (CurrentSurfaceTexture::Lost, Acquire::Recreate),
            ] {
                assert_eq!(acquire_status(&status).unwrap(), decision);
            }
            assert!(acquire_status(&CurrentSurfaceTexture::Validation).is_err());
        });
        let lines = log.recent_lines().join("\n");
        for status in ["Timeout", "Occluded", "Outdated", "Lost", "Validation"] {
            assert!(lines.contains(&format!("status={status}")), "{lines}");
        }
    }

    #[test]
    fn lch_044_uncaptured_gpu_error_is_logged_and_marks_device_failed() {
        // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::lch_044_uncaptured_gpu_error_is_logged_and_marks_device_failed"
        )) {
            return;
        }
        let failed = AtomicBool::new(false);
        let (subscriber, log) = build_subscriber(&LogSettings {
            console: false,
            ..Default::default()
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            assert!(check_gpu(&failed).is_ok());
            log_gpu_error(
                &failed,
                &wgpu::Error::Validation {
                    source: Box::new(io::Error::other("synthetic GPU error")),
                    description: "synthetic surface validation".to_owned(),
                },
            );
            assert!(check_gpu(&failed).is_err());
        });
        let lines = log.recent_lines().join("\n");
        assert!(lines.contains("uncaptured launcher GPU error"), "{lines}");
        assert!(lines.contains("synthetic surface validation"), "{lines}");
    }
}
