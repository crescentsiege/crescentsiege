//! Shared device setup for windowed and headless rendering (REN-001).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use cs_platform::diagnostics::GpuAdapterSummary;
use cs_platform::window::PixelSize;

use crate::timing::PassTimer;

const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN
    .union(wgpu::Backends::METAL)
    .union(wgpu::Backends::DX12);
const REQUIRED_FEATURES: wgpu::Features = wgpu::Features::TEXTURE_COMPRESSION_BC;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RenderError {
    #[error("the renderer requires one of the Vulkan, Metal or DX12 backends")]
    Backend,
    #[error("no suitable GPU adapter: {0}")]
    Adapter(#[from] wgpu::RequestAdapterError),
    #[error("GPU adapter {0} lacks required BC1–BC7 texture compression (TEXTURE_COMPRESSION_BC)")]
    MissingBc(String),
    #[error("cannot open the GPU device: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
    #[error("the GPU reported an error or was lost")]
    GpuFailure,
    #[error("GPU poll failed: {0}")]
    Poll(#[from] wgpu::PollError),
    #[error("invalid render target size {size:?}; each side must be in 1..={max}")]
    Size { size: PixelSize, max: u32 },
    #[error("{samples}× multisampling with resolve is unavailable for {format:?} on this adapter")]
    Multisampling {
        samples: u32,
        format: wgpu::TextureFormat,
    },
    #[error("cannot create the GPU surface: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("the GPU adapter has no compatible SDR format for this window")]
    SurfaceFormat,
    #[error("validation error while acquiring a surface frame")]
    SurfaceValidation,
    #[error("cannot start the render thread: {0}")]
    RenderThread(#[source] std::io::Error),
    #[error("the render thread disconnected")]
    RenderThreadDisconnected,
    #[error("there is no rendered image to read back")]
    NoImage,
    #[error("the readback buffer exceeds the renderer's size limits")]
    ReadbackSize,
    #[error("the readback did not complete")]
    ReadbackIncomplete,
    #[error("cannot map the readback buffer: {0}")]
    ReadbackMap(#[from] wgpu::BufferAsyncError),
    #[error("{operation} did not finish within {timeout:?}")]
    Timeout {
        operation: &'static str,
        timeout: Duration,
    },
}

/// The process-wide headless device (see [`GpuDevice::headless`]).
static HEADLESS: Mutex<Option<GpuDevice>> = Mutex::new(None);
/// Serialises Vulkan instance and device creation within the process.
static DEVICE_CREATION: Mutex<()> = Mutex::new(());

/// Device, adapter and queue shared by renderer targets on the same GPU.
#[derive(Debug, Clone)]
pub struct GpuDevice {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    failed: Arc<AtomicBool>,
    /// REN-051's pass timer, once started; `Some(None)` when the device has no timestamp queries.
    pass_timer: Arc<OnceLock<Option<PassTimer>>>,
}

impl GpuDevice {
    /// Returns the process-wide device without a display handle or window, opening it on first
    /// use. Every headless caller (off-screen targets, tools, tests) shares this one device, and
    /// it stays open until the process exits.
    ///
    /// Opening and destroying a device per caller made concurrent callers hang: with several
    /// devices alive in one process on a busy machine, `vkDestroyDevice` could wait forever
    /// on a driver thread spinning at full CPU while holding the Vulkan loader's lock, which
    /// blocked every other thread's Vulkan calls. A device that has failed or been lost is
    /// replaced on the next call.
    pub fn headless() -> Result<Self, RenderError> {
        let mut shared = HEADLESS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(gpu) = shared.as_ref()
            && gpu.check_health().is_ok()
        {
            return Ok(gpu.clone());
        }
        let instance = new_instance(wgpu::InstanceDescriptor::new_without_display_handle())?;
        let gpu = Self::open(&instance, None)?;
        // A failed predecessor is released here, or when its last user drops it.
        *shared = Some(gpu.clone());
        Ok(gpu)
    }

    pub(crate) fn open(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, RenderError> {
        let _creation = DEVICE_CREATION.lock().unwrap_or_else(PoisonError::into_inner);
        let adapter = select_adapter(instance, surface)?;
        let info = adapter.get_info();
        cs_platform::crash::context().set_gpu(
            info.name.clone(),
            format!("{:?}", info.backend),
            format!("{} {}", info.driver, info.driver_info),
        );
        tracing::info!(adapter = %info.name, backend = ?info.backend, "GPU adapter selected");
        check_features(&info.name, adapter.features())?;
        let optional_features = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("cs-render"),
            required_features: REQUIRED_FEATURES | (adapter.features() & optional_features),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            ..Default::default()
        }))?;

        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        device.on_uncaptured_error(Arc::new(move |error| {
            tracing::error!(%error, "GPU error");
            flag.store(true, Ordering::Relaxed);
        }));
        let flag = failed.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                tracing::error!(?reason, %message, "GPU device lost");
                flag.store(true, Ordering::Relaxed);
            }
        });
        Ok(Self {
            adapter,
            device,
            queue,
            failed,
            pass_timer: Arc::default(),
        })
    }

    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// PLAT-062's description of the adapter this device runs on, as [`diagnostic_adapter`] gives it.
    pub fn adapter_summary(&self) -> GpuAdapterSummary {
        adapter_summary(&self.adapter)
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// REN-051: starts timing the passes of every frame presented on this device, and returns the timer to read
    /// the times from; `None` when the device has no timestamp queries (`TIMESTAMP_QUERY`, enabled at
    /// [`Self::open`] when the adapter offers it). Every clone of the device shares the timer.
    pub fn pass_timer(&self) -> Option<&PassTimer> {
        self.pass_timer
            .get_or_init(|| PassTimer::new(&self.device, &self.queue))
            .as_ref()
    }

    /// The pass timer if [`Self::pass_timer`] has started it.
    pub(crate) fn running_pass_timer(&self) -> Option<&PassTimer> {
        self.pass_timer.get().and_then(Option::as_ref)
    }

    pub fn is_healthy(&self) -> bool {
        !self.failed.load(Ordering::Relaxed)
    }

    pub(crate) fn check_health(&self) -> Result<(), RenderError> {
        if self.is_healthy() {
            Ok(())
        } else {
            Err(RenderError::GpuFailure)
        }
    }

    pub(crate) fn check_size(&self, size: PixelSize) -> Result<(), RenderError> {
        let max = self.device.limits().max_texture_dimension_2d;
        if size.is_empty() || size.width > max || size.height > max {
            Err(RenderError::Size { size, max })
        } else {
            Ok(())
        }
    }
}

pub(crate) fn new_instance(desc: wgpu::InstanceDescriptor) -> Result<wgpu::Instance, RenderError> {
    let mut desc = desc.with_env();
    desc.backends &= BACKENDS;
    if (desc.backends & wgpu::Instance::enabled_backend_features()).is_empty() {
        return Err(RenderError::Backend);
    }
    Ok(wgpu::Instance::new(desc))
}

fn select_adapter(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, RenderError> {
    Ok(pollster::block_on(instance.request_adapter(
        &wgpu::RequestAdapterOptions {
            compatible_surface: surface,
            power_preference: wgpu::PowerPreference::from_env().unwrap_or_default(),
            ..Default::default()
        },
    ))?)
}

fn check_features(name: &str, features: wgpu::Features) -> Result<(), RenderError> {
    if features.contains(REQUIRED_FEATURES) {
        Ok(())
    } else {
        Err(RenderError::MissingBc(name.to_owned()))
    }
}

/// Probes the preferred headless adapter for `--diagnostics`. Reports capabilities even if BC is missing.
pub fn diagnostic_adapter() -> Result<GpuAdapterSummary, RenderError> {
    let instance = new_instance(wgpu::InstanceDescriptor::new_without_display_handle())?;
    let adapter = select_adapter(&instance, None)?;
    Ok(adapter_summary(&adapter))
}

fn adapter_summary(adapter: &wgpu::Adapter) -> GpuAdapterSummary {
    let info = adapter.get_info();
    let features = adapter.features();
    let limits = adapter.limits();
    GpuAdapterSummary {
        name: info.name,
        vendor: info.vendor,
        device: info.device,
        device_type: format!("{:?}", info.device_type),
        backend: format!("{:?}", info.backend),
        driver: info.driver,
        driver_info: info.driver_info,
        features: format!("{features:?}"),
        limits_summary: format!(
            "max_texture_2d={}, max_bind_groups={}, max_buffer_size={}",
            limits.max_texture_dimension_2d, limits.max_bind_groups, limits.max_buffer_size,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_ren_01_adapter_without_bc_is_refused() {
        let error = check_features("test GPU", wgpu::Features::empty()).unwrap_err();
        assert!(matches!(error, RenderError::MissingBc(_)));
        assert!(
            error
                .to_string()
                .contains("test GPU lacks required BC1–BC7 texture compression")
        );
        check_features("test GPU", REQUIRED_FEATURES).unwrap();
    }
}
