mod common;

use cs_platform::window::PixelSize;
use cs_render::testing::{Tolerance, assert_matches, assert_matches_with_tolerance};
use cs_render::wgpu;
use cs_render::{
    Brightness, Color, ColourPipeline, GpuDevice, Multisampling, OffscreenTarget, RenderError, RenderOptions,
    RgbaImage,
};

fn render_pipeline(target: &OffscreenTarget, wgsl: &str) -> wgpu::RenderPipeline {
    let device = target.gpu().device();
    let options = target.options();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("image test scene"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("image test pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: options.multisampling.sample_count(),
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(options.color_pipeline.scene_format().into())],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn image(size: PixelSize, pixel: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
    let pixel = &pixel;
    RgbaImage {
        width: size.width,
        height: size.height,
        rgba: (0..size.height)
            .flat_map(|y| (0..size.width).flat_map(move |x| pixel(x, y)))
            .collect(),
    }
}

#[test]
fn t_ren_01_headless_clear_and_flat_triangle() {
    common::gpu_test("t_ren_01_headless_clear_and_flat_triangle", || {
        // The odd row width exercises stripping readback buffer alignment. The asymmetric scene
        // checks that readback has the correct origin and channel order.
        let size = PixelSize::new(37, 29);
        let mut target = OffscreenTarget::new(size).unwrap();
        let info = target.gpu().adapter().get_info();
        eprintln!(
            "T-REN-01: {} ({:?}, {:?})",
            info.name, info.backend, info.device_type
        );
        assert!(matches!(
            info.backend,
            wgpu::Backend::Vulkan | wgpu::Backend::Dx12 | wgpu::Backend::Metal
        ));
        assert!(
            target
                .gpu()
                .device()
                .features()
                .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
        );
        assert!(matches!(target.read_back(), Err(RenderError::NoImage)));
        let pipeline = render_pipeline(
            &target,
            r"
        @vertex
        fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
            let corners = array(vec2f(5, 4), vec2f(23.25, 4), vec2f(5, 22.25));
            let xy = corners[index] / vec2f(37, 29) * vec2f(2, -2) + vec2f(-1, 1);
            return vec4f(xy, 0, 1);
        }

        @fragment
        fn fs() -> @location(0) vec4f {
            return vec4f(224, 128, 48, 255) / 255.0;
        }
    ",
        );
        target
            .render(
                Color {
                    r: 16.0 / 255.0,
                    g: 32.0 / 255.0,
                    b: 64.0 / 255.0,
                    a: 1.0,
                },
                |pass| {
                    pass.set_pipeline(&pipeline);
                    pass.draw(0..3, 0..1);
                },
            )
            .unwrap();
        let expected = image(size, |x, y| {
            // Evaluate coverage at pixel centres. Neither axis edge nor the diagonal crosses a centre.
            if x >= 5 && y >= 4 && x + y <= 26 {
                [224, 128, 48, 255]
            } else {
                [16, 32, 64, 255]
            }
        });
        assert_matches(
            "t_ren_01_clear_and_triangle",
            &expected,
            &target.read_back().unwrap(),
        )
        .unwrap();
    });
}

#[test]
fn ren_010_011_midgrey_sampling_and_display_brightness() {
    common::gpu_test("ren_010_011_midgrey_sampling_and_display_brightness", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(11, 7);
        let device = gpu.device();
        let grey = f64::from(128_u8) / 255.0;
        let decoded = ((grey + 0.055) / 1.055).powf(2.4);
        for color_pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
            let half_light = match color_pipeline {
                ColourPipeline::Gamma => grey * 0.5,
                ColourPipeline::Linear => 1.055 * (decoded * 0.5).powf(1.0 / 2.4) - 0.055,
            };
            let format = color_pipeline.color_texture_format(wgpu::TextureFormat::Rgba8Unorm);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("stored mid-grey texel"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            gpu.queue().write_texture(
                texture.as_image_copy(),
                &[128, 128, 128, 173],
                wgpu::TexelCopyBufferLayout::default(),
                texture.size(),
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            for exponent in [1.0, 0.5, 2.0] {
                let options = RenderOptions {
                    color_pipeline,
                    brightness: Brightness::new(exponent).unwrap(),
                    ..Default::default()
                };
                let mut target = OffscreenTarget::with_device(&gpu, size, options).unwrap();
                let pipeline = render_pipeline(
                    &target,
                    r"
                @group(0) @binding(0) var texel: texture_2d<f32>;

                @vertex
                fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
                    let positions = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
                    return vec4f(positions[index], 0, 1);
                }

                @fragment
                fn fs(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
                    let rgba = textureLoad(texel, vec2i(0), 0);
                    let light = select(1.0, 0.5, pixel.x >= 5.0);
                    return vec4f(rgba.rgb * light, rgba.a);
                }
            ",
                );
                let source = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("stored texel"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                target
                    .render(Color::BLACK, |pass| {
                        pass.set_pipeline(&pipeline);
                        pass.set_bind_group(0, &source, &[]);
                        pass.draw(0..3, 0..1);
                    })
                    .unwrap();
                let reference = image(size, |x, _| {
                    let displayed = if x < 5 { grey } else { half_light };
                    let byte = (displayed.powf(exponent) * 255.0).round() as u8;
                    [byte, byte, byte, 173]
                });
                let tolerance = Tolerance {
                    min_matching_percent: 100,
                    max_channel_error: 1,
                    max_mean_channel_error: 1,
                };
                let case = format!("ren_010_011_{color_pipeline:?}_{}", (exponent * 10.0) as u32);
                assert_matches_with_tolerance(&case, &reference, &target.read_back().unwrap(), tolerance)
                    .unwrap();
            }
        }
    });
}

#[test]
fn ren_004_multisampling_resolves_into_the_same_display_pass() {
    common::gpu_test(
        "ren_004_multisampling_resolves_into_the_same_display_pass",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let size = PixelSize::new(7, 5);
            for multisampling in [Multisampling::X2, Multisampling::X4] {
                let options = RenderOptions {
                    multisampling,
                    ..Default::default()
                };
                let target = OffscreenTarget::with_device(&gpu, size, options);
                let mut target = match target {
                    Err(RenderError::Multisampling { samples: 2, .. }) => {
                        eprintln!(
                            "2× multisampling is unavailable on this adapter; verified the explicit error"
                        );
                        continue;
                    }
                    other => other.unwrap(),
                };
                target
                    .render(
                        Color {
                            r: 0.0,
                            g: 1.0,
                            b: 0.0,
                            a: 1.0,
                        },
                        |_| {},
                    )
                    .unwrap();
                let case = format!("ren_004_multisampling_{}", multisampling.sample_count());
                assert_matches(
                    &case,
                    &image(size, |_, _| [0, 255, 0, 255]),
                    &target.read_back().unwrap(),
                )
                .unwrap();
            }
        },
    );
}
