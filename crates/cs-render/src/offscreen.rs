//! Headless rendering and RGBA8 readback (REN-061).

use std::sync::mpsc;
use std::time::Duration;

use cs_platform::window::PixelSize;

use crate::colour::{DisplayPass, SceneTarget, extent};
use crate::timing::FrameTimer;
use crate::{GpuDevice, RenderError, RenderOptions, RgbaImage};

const READBACK_TIMEOUT: Duration = Duration::from_secs(10);

/// An off-screen target with the same scene and display passes as a window.
#[derive(Debug)]
pub struct OffscreenTarget {
    gpu: GpuDevice,
    size: PixelSize,
    options: RenderOptions,
    display: DisplayPass,
    scene: SceneTarget,
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
    rendered: bool,
}

impl OffscreenTarget {
    /// Opens a headless renderer with neutral defaults.
    pub fn new(size: PixelSize) -> Result<Self, RenderError> {
        Self::with_device(&GpuDevice::headless()?, size, RenderOptions::default())
    }

    /// Reuses an open device and sets the colour pipeline, sample count and brightness.
    pub fn with_device(
        gpu: &GpuDevice,
        size: PixelSize,
        options: RenderOptions,
    ) -> Result<Self, RenderError> {
        gpu.check_size(size)?;
        let format = options.color_pipeline.output_format();
        let display = DisplayPass::new(gpu, options, format)?;
        let device = gpu.device();
        let scene = display.target(device, size);
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("off-screen output"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        gpu.check_health()?;
        Ok(Self {
            gpu: gpu.clone(),
            size,
            options,
            display,
            scene,
            output,
            output_view,
            rendered: false,
        })
    }

    pub fn gpu(&self) -> &GpuDevice {
        &self.gpu
    }

    pub fn options(&self) -> RenderOptions {
        self.options
    }

    /// Clears the scene in its working colour space and records draws before the final display pass.
    pub fn render(
        &mut self,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) -> Result<(), RenderError> {
        self.render_timed(clear, draw, None)?;
        Ok(())
    }

    /// Submit the usual off-screen passes and, if requested, resolve their timestamp queries.
    pub fn render_timed(
        &mut self,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
        mut timer: Option<&mut FrameTimer>,
    ) -> Result<wgpu::SubmissionIndex, RenderError> {
        self.gpu.check_health()?;
        let mut encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("off-screen render"),
            });
        // REN-051: a benchmark's frame timer takes the place of the statistics' pass timer.
        let mut live = self
            .gpu
            .running_pass_timer()
            .and_then(|live| live.frame(timer.is_none()));
        self.display.encode_timed(
            &mut encoder,
            &self.scene,
            &self.output_view,
            clear,
            draw,
            (timer.as_deref_mut(), live.as_ref()),
        );
        if let Some(timer) = timer {
            timer.resolve(&mut encoder);
        }
        if let Some(live) = &mut live {
            live.resolve(&mut encoder);
        }
        let submission = self.gpu.queue().submit([encoder.finish()]);
        self.gpu.check_health()?;
        if let Some(live) = live {
            live.submitted();
        }
        self.rendered = true;
        Ok(submission)
    }

    /// Copies the presented image through a mapped staging buffer. Returns tightly packed,
    /// top-to-bottom RGBA8 with straight alpha. This testing path waits for the copy to finish.
    pub fn read_back(&self) -> Result<RgbaImage, RenderError> {
        if !self.rendered {
            return Err(RenderError::NoImage);
        }
        read_rgba(&self.gpu, self.size, &self.output)
    }
}

pub(crate) fn read_rgba(
    gpu: &GpuDevice,
    size: PixelSize,
    texture: &wgpu::Texture,
) -> Result<RgbaImage, RenderError> {
    gpu.check_health()?;
    let device = gpu.device();
    let row_bytes = size.width * 4;
    let padded_row =
        row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer_size = u64::from(padded_row) * u64::from(size.height);
    if buffer_size > device.limits().max_buffer_size || usize::try_from(buffer_size).is_err() {
        return Err(RenderError::ReadbackSize);
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("off-screen readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("copy off-screen output"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(size.height),
            },
        },
        extent(size),
    );
    let (mapped, result) = mpsc::channel();
    encoder.map_buffer_on_submit(&buffer, wgpu::MapMode::Read, .., move |status| {
        let _ = mapped.send(status);
    });
    let submission = gpu.queue().submit([encoder.finish()]);
    // Block on the GPU fence with a bound; never spin on `PollType::Poll`.
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(READBACK_TIMEOUT),
        })
        .map_err(|error| match error {
            wgpu::PollError::Timeout => RenderError::Timeout {
                operation: "waiting for the off-screen readback",
                timeout: READBACK_TIMEOUT,
            },
            other => RenderError::Poll(other),
        })?;
    // On a shared device another thread's poll can collect this completion and run the map
    // callback just after our wait returns, so wait for the callback too, with a bound.
    result
        .recv_timeout(READBACK_TIMEOUT)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => RenderError::Timeout {
                operation: "waiting for the off-screen readback mapping",
                timeout: READBACK_TIMEOUT,
            },
            mpsc::RecvTimeoutError::Disconnected => RenderError::ReadbackIncomplete,
        })??;
    gpu.check_health()?;

    let rgba = {
        let pixels = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|_| RenderError::ReadbackIncomplete)?;
        let byte_count = usize::try_from(u64::from(row_bytes) * u64::from(size.height))
            .map_err(|_| RenderError::ReadbackSize)?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(byte_count)
            .map_err(|_| RenderError::ReadbackSize)?;
        for row in pixels.chunks_exact(padded_row as usize) {
            let pixels = row
                .get(..row_bytes as usize)
                .ok_or(RenderError::ReadbackIncomplete)?;
            rgba.extend_from_slice(pixels);
        }
        rgba
    };
    buffer.unmap();
    Ok(RgbaImage {
        width: size.width,
        height: size.height,
        rgba,
    })
}
