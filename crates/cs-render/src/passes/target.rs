use std::time::Instant;

use cs_platform::window::PixelSize;

use super::categories::{CategoryOutput, CategoryTarget, WorldCategory};
use super::{ClassicFrame, ClassicRenderer, DEPTH_FORMAT, FrameStats, ScenePass};
use crate::colour::extent;
use crate::material::MaterialTexture;
use crate::timing::{ClassicQueries, FrameTimer, PassTimer, PhysicalPass};
use crate::world::sky::EnvironmentRenderer;
use crate::{GpuDevice, RenderError, wgpu};

/// A depth-backed classic scene of the same physical size and render options as the receiving
/// window or off-screen frame. Resize by creating a replacement.
#[derive(Debug, Clone)]
pub struct ClassicTarget {
    gpu: GpuDevice,
    size: PixelSize,
    colour: wgpu::TextureView,
    multisampled: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    present_pipeline: wgpu::RenderPipeline,
    present_group: wgpu::BindGroup,
}

impl ClassicRenderer {
    pub fn create_target(&self, size: PixelSize) -> Result<ClassicTarget, RenderError> {
        self.gpu.check_size(size)?;
        let device = self.gpu.device();
        let format = self.options.color_pipeline.scene_format();
        let samples = self.options.multisampling.sample_count();
        for attachment_format in [format, DEPTH_FORMAT] {
            let flags = if device
                .features()
                .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            {
                self.gpu
                    .adapter()
                    .get_texture_format_features(attachment_format)
                    .flags
            } else {
                attachment_format
                    .guaranteed_format_features(device.features())
                    .flags
            };
            if samples > 1
                && (!flags.sample_count_supported(samples)
                    || (attachment_format == format
                        && !flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)))
            {
                return Err(RenderError::Multisampling {
                    samples,
                    format: attachment_format,
                });
            }
        }
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let image = |label, format, sample_count, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent(size),
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let colour = image(
            "classic scene",
            format,
            1,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let multisampled =
            (samples > 1).then(|| image("multisampled classic scene", format, samples, attachment));
        let depth = image("classic depth", DEPTH_FORMAT, samples, attachment);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("copy classic working colour"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/classic_present.wgsl").into()),
        });
        let present_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("copy classic scene to frame"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("copy_colour"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.gpu.check_health()?;
        let present_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("classic working colour"),
            layout: &present_pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&colour),
            }],
        });
        self.gpu.check_health()?;
        Ok(ClassicTarget {
            gpu: self.gpu.clone(),
            size,
            colour,
            multisampled,
            depth,
            present_pipeline,
            present_group,
        })
    }
}

impl ClassicTarget {
    pub fn size(&self) -> PixelSize {
        self.size
    }

    /// Use the environment clear colour and record its sky and weather at their ordered stages.
    pub fn prepare_environment(
        &self,
        frame: ClassicFrame<'_>,
        renderer: &mut EnvironmentRenderer,
        environment: &cs_world::environment::Frame<'_>,
        textures: impl FnMut(&str) -> Option<MaterialTexture>,
        extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
    ) -> Result<PreparedScene, RenderError> {
        self.prepare_environment_timed(frame, renderer, environment, textures, extra, None)
    }

    /// Record environment and classic draws with optional per-pass timing.
    pub fn prepare_environment_timed(
        &self,
        frame: ClassicFrame<'_>,
        renderer: &mut EnvironmentRenderer,
        environment: &cs_world::environment::Frame<'_>,
        textures: impl FnMut(&str) -> Option<MaterialTexture>,
        mut extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
        timer: Option<&mut FrameTimer>,
    ) -> Result<PreparedScene, RenderError> {
        let draws = renderer.prepare_with_categories(
            frame.scene.camera,
            self.size,
            environment,
            &frame.defaults,
            textures,
            frame.settings.world_categories,
        )?;
        let (draw_calls, triangles) = draws.geometry_counts();
        let mut prepared = self.prepare_timed(
            frame,
            draws.clear_colour(),
            Some(&draws),
            |stage, pass| {
                draws.record(stage, pass);
                extra(stage, pass);
            },
            timer,
        )?;
        prepared.stats.draw_calls += draw_calls;
        prepared.stats.triangles += triangles;
        Ok(prepared)
    }

    /// Record a scene with a colour and depth clear. The resulting command buffer is submitted
    /// when presented, after the receiving frame has acquired its surface.
    pub fn prepare(
        &self,
        frame: ClassicFrame<'_>,
        clear: wgpu::Color,
        extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
    ) -> Result<PreparedScene, RenderError> {
        let clear = frame.renderer.options.color_pipeline.decode_clear(clear);
        self.prepare_timed(frame, clear, None, extra, None)
    }

    fn prepare_timed(
        &self,
        mut frame: ClassicFrame<'_>,
        clear: wgpu::Color,
        environment: Option<&crate::world::sky::PreparedEnvironment>,
        extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
        mut timer: Option<&mut FrameTimer>,
    ) -> Result<PreparedScene, RenderError> {
        self.gpu.check_health()?;
        let stats = frame.stats();
        let projection = frame.scene.camera.projection;
        let start = timer.as_ref().map(|_| Instant::now());
        // REN-051: a benchmark's frame timer takes the place of the statistics' pass timer.
        let mut live = timer
            .is_none()
            .then(|| self.gpu.running_pass_timer().and_then(PassTimer::classic))
            .flatten();
        let mut encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("classic frame"),
            });
        let uploads = frame.upload_draws();
        let depth_attachment = || wgpu::RenderPassDepthStencilAttachment {
            view: &self.depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Discard,
            }),
            stencil_ops: None,
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("classic scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: self.multisampled.as_ref().unwrap_or(&self.colour),
                    resolve_target: self.multisampled.as_ref().map(|_| &self.colour),
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: if self.multisampled.is_some() {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                depth_stencil_attachment: Some(depth_attachment()),
                timestamp_writes: timer
                    .as_deref()
                    .and_then(|timer| timer.writes(PhysicalPass::Classic)),
                ..Default::default()
            });
            frame.record_stages::<false>(&mut pass, &uploads, extra, timer.as_deref_mut(), live.as_mut());
        }
        if let Some(live) = &live {
            live.resolve(&mut encoder);
        }
        let categories = if frame.settings.world_categories {
            let samples = frame.renderer.options.multisampling.sample_count();
            let target = CategoryTarget::new(&self.gpu, self.size, samples)?;
            let clear = if environment.is_some() {
                WorldCategory::Sky
            } else {
                WorldCategory::Unclassified
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("classic world categories"),
                    color_attachments: &[Some(target.attachment(clear))],
                    depth_stencil_attachment: Some(depth_attachment()),
                    ..Default::default()
                });
                frame.record_stages::<true>(
                    &mut pass,
                    &uploads,
                    |stage, pass| {
                        if let Some(environment) = environment {
                            environment.record_categories(stage, pass);
                        }
                    },
                    None,
                    None,
                );
            }
            Some(target.finish(&mut encoder, &mut frame.renderer.category_resolve))
        } else {
            None
        };
        let commands = encoder.finish();
        if let (Some(timer), Some(start)) = (timer, start) {
            timer.physical(PhysicalPass::Classic, start);
        }
        self.gpu.check_health()?;
        Ok(PreparedScene {
            target: self.clone(),
            commands,
            categories,
            stats,
            camera_aspect: (projection.y_axis.y / projection.x_axis.x).abs(),
            queries: live,
        })
    }
}

/// Commands and working-colour copy for a single scene. Move this into the receiving frame
/// callback. Dropping it before presentation drops the unsubmitted commands.
#[derive(Debug)]
pub struct PreparedScene {
    target: ClassicTarget,
    commands: wgpu::CommandBuffer,
    categories: Option<CategoryOutput>,
    stats: FrameStats,
    camera_aspect: f32,
    /// REN-051's stage timestamps, while the device's pass timer runs.
    queries: Option<ClassicQueries>,
}

impl PreparedScene {
    /// Physical viewport of the recorded scene.
    pub fn size(&self) -> PixelSize {
        self.target.size()
    }

    /// Aspect ratio of the projection used when recording the scene.
    pub fn camera_aspect(&self) -> f32 {
        self.camera_aspect
    }

    /// Submit a scene for sampling as a texture, such as a character preview in a UI cell.
    pub fn into_texture(self) -> wgpu::TextureView {
        let Self { target, commands, .. } = self;
        target.gpu.queue().submit([commands]);
        target.colour
    }

    /// Optional world categories. Read the attachment after submitting this scene.
    pub fn category_output(&self) -> Option<CategoryOutput> {
        self.categories.clone()
    }

    /// Statistics for the recorded scene (ENG-121).
    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    /// Submit the classic scene and copy its working colour in a window or off-screen
    /// callback. The receiving frame applies its usual display encoding and brightness.
    pub fn present(self, pass: &mut wgpu::RenderPass<'_>) {
        let Self {
            target,
            commands,
            queries,
            ..
        } = self;
        target.gpu.queue().submit([commands]);
        if let Some(queries) = queries {
            queries.presented();
        }
        pass.set_pipeline(&target.present_pipeline);
        pass.set_bind_group(0, &target.present_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests {
    use super::*;
    use crate::material::MaterialDefaults;
    use crate::passes::PassSettings;
    use crate::shading::{Camera, LightingSettings, Mat4, Scene, Vec3};
    use crate::{OffscreenTarget, RenderOptions};

    #[test]
    fn ren_051_frame_time_is_measured_per_pass() {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(16, 16);
        let options = RenderOptions::default();
        let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
        let target = renderer.create_target(size).unwrap();
        let mut offscreen = OffscreenTarget::with_device(&gpu, size, options).unwrap();
        let scene = Scene {
            camera: Camera {
                view: Mat4::IDENTITY,
                projection: Mat4::IDENTITY,
                eye: Vec3::ZERO,
                far: 1.0,
            },
            ambient: [1.0; 3],
            fog: None,
            lighting: LightingSettings::default(),
        };
        let features = gpu.device().features();
        let timestamps = features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let in_passes = timestamps && features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
        let settings = PassSettings::default();
        let stages: Vec<_> = settings.order().map(ScenePass::name).collect();
        let mut expected = stages.clone();
        expected.extend(["Classic", "SceneCopy", "Display", "Skinning"]);

        let mut timer = FrameTimer::new(&gpu);
        // The second frame shows that `begin` starts each frame's passes afresh.
        for _ in 0..2 {
            timer.begin();
            let frame = renderer.begin_frame(scene, MaterialDefaults::default(), settings);
            let mut recorded = Vec::new();
            let prepared = target
                .prepare_timed(
                    frame,
                    wgpu::Color::BLACK,
                    None,
                    |stage, _| recorded.push(stage.name()),
                    Some(&mut timer),
                )
                .unwrap();
            assert_eq!(recorded, stages);
            let submission = offscreen
                .render_timed(
                    wgpu::Color::BLACK,
                    |pass| prepared.present(pass),
                    Some(&mut timer),
                )
                .unwrap();
            let time = timer.finish(submission).unwrap();

            let names: Vec<_> = time.passes.iter().map(|pass| pass.name).collect();
            assert_eq!(names, expected);
            let pass = |name: &str| time.passes.iter().find(|pass| pass.name == name).unwrap();
            for pass in &time.passes {
                assert!(pass.cpu_ms.is_finite() && pass.cpu_ms >= 0.0, "{pass:?}");
                if let Some(ms) = pass.gpu_ms {
                    assert!(ms.is_finite() && ms >= 0.0, "{pass:?}");
                }
            }
            // Stages are recorded inside the classic pass, and the physical passes inside the frame.
            let staged: f64 = time.passes[..stages.len()].iter().map(|pass| pass.cpu_ms).sum();
            assert!(pass("Classic").cpu_ms >= staged, "{time:?}");
            let physical: f64 = ["Classic", "SceneCopy", "Display"]
                .map(|name| pass(name).cpu_ms)
                .iter()
                .sum();
            assert!(time.cpu_ms >= physical, "{time:?}");
            assert!(time.frame_ms >= time.cpu_ms, "{time:?}");
            assert_eq!(time.skinned_instances, 0);
            assert_eq!(pass("Skinning").cpu_ms, 0.0);

            // GPU times are present exactly where the device can measure them. Each physical
            // pass records commands, so each has its own CPU time.
            for name in ["Classic", "SceneCopy", "Display"] {
                assert!(pass(name).cpu_ms > 0.0, "{name}: {time:?}");
                assert_eq!(pass(name).gpu_ms.is_some(), timestamps, "{name}");
            }
            for stage in &stages {
                assert_eq!(pass(stage).gpu_ms.is_some(), in_passes, "{stage}");
            }
            assert_eq!(time.gpu_ms.is_some(), timestamps);
        }
        println!("timestamps: {timestamps}, inside passes: {in_passes}");
    }
}
