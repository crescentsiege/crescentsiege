#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::collections::HashMap;
use std::time::Duration;

use cs_formats::mesh::{
    Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Comparison, Filter, MipFilter,
    SecondStage, SortGroup, Texture2Mode, Texture2Uv, TextureSource,
};
use cs_formats::texture::{
    ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    write,
};
use cs_platform::window::PixelSize;
use cs_render::material::{
    Material, MaterialClock, MaterialDefaults, MaterialTexture, MaterialTextures, MaterialViews,
};
use cs_render::passes::{ClassicRenderer, Draw, DrawKind, DrawRange, IndexDraw, PassSettings, ScenePass};
use cs_render::resources::AssetId;
use cs_render::shading::{
    Camera, Fog, FogMeasure, FogMode, Light, LightKind, LightingSettings, Mat4, Scene, Vec3, Vertex,
};
use cs_render::testing::{
    GPU_FILTER_LINEAR_ERROR, Tolerance, assert_matches_linear, assert_matches_with_tolerance, compare,
    compare_linear, cpu_reference as cpu,
};
use cs_render::{
    Color, ColourPipeline, GpuDevice, OffscreenTarget, RenderOptions, RgbaImage, TextureCache,
    TextureCacheConfig, wgpu,
};
use glam::Vec4;
use wgpu::util::DeviceExt as _;

const CLEAR: [f32; 4] = [0.16, 0.25, 0.36, 0.7];
const QUAD: [u16; 6] = [0, 1, 2, 2, 1, 3];
const FAN: [u16; 12] = [0, 1, 4, 1, 3, 4, 3, 2, 4, 2, 0, 4];

struct Fixture<'a> {
    image: &'a [RgbaImage],
    view: Option<MaterialTexture>,
    srgb: bool,
}

impl Fixture<'_> {
    fn reference(&self) -> Option<cpu::Texture<'_>> {
        (!self.image.is_empty()).then_some(cpu::Texture {
            mips: self.image,
            srgb: self.srgb,
        })
    }
}

struct Quad<'a> {
    vertices: Vec<Vertex>,
    indices: Vec<u16>,
    material: Material,
    base_op: Option<Texture2Mode>,
    first: Fixture<'a>,
    second: Fixture<'a>,
    position: Vec3,
    model: Mat4,
    kind: DrawKind,
    lights: Vec<Light>,
}

fn scene(size: PixelSize) -> Scene {
    Scene {
        camera: Camera::perspective(
            Vec3::ZERO,
            Vec3::NEG_Z,
            Vec3::Y,
            std::f32::consts::FRAC_PI_2,
            size.width as f32 / size.height as f32,
            0.1,
            50.0,
        )
        .unwrap(),
        ambient: [0.17, 0.13, 0.09],
        fog: None,
        lighting: LightingSettings::default(),
    }
}

fn position(camera: Camera, size: PixelSize, [x, y]: [f32; 2], distance: f32) -> [f32; 3] {
    [
        ((2.0 * x / size.width as f32) - 1.0) * distance / camera.projection.x_axis.x,
        (1.0 - (2.0 * y / size.height as f32)) * distance / camera.projection.y_axis.y,
        -distance,
    ]
}

fn quad<'a>(scene: Scene, size: PixelSize, bounds: [f32; 4], distances: [f32; 4]) -> Quad<'a> {
    let [l, t, r, b] = bounds;
    let vertices = [[l, t], [l, b], [r, t], [r, b]]
        .into_iter()
        .zip(distances)
        .zip([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]])
        .map(|((pixel, distance), uv)| Vertex {
            position: position(scene.camera, size, pixel, distance),
            normal: [0.0, 0.0, 1.0],
            uv0: uv,
            uv1: [1.0 - uv[0], uv[1]],
            ..Vertex::default()
        })
        .collect();
    let empty = || Fixture {
        image: &[],
        view: None,
        srgb: false,
    };
    Quad {
        vertices,
        indices: QUAD.to_vec(),
        material: Material::default(),
        base_op: None,
        first: empty(),
        second: empty(),
        position: Vec3::new(0.0, 0.0, -distances[0]),
        model: Mat4::IDENTITY,
        kind: DrawKind::Shape,
        lights: Vec::new(),
    }
}

fn buffer(gpu: &GpuDevice, contents: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    gpu.device()
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage,
        })
}

fn render(
    gpu: &GpuDevice,
    options: RenderOptions,
    size: PixelSize,
    scene: Scene,
    quads: &[Quad<'_>],
    defaults: MaterialDefaults,
    settings: PassSettings,
) -> RgbaImage {
    Harness::new(gpu, options, size).render(scene, quads, defaults, settings)
}

struct Harness {
    gpu: GpuDevice,
    renderer: ClassicRenderer,
    target: cs_render::passes::ClassicTarget,
    offscreen: OffscreenTarget,
}

impl Harness {
    fn new(gpu: &GpuDevice, options: RenderOptions, size: PixelSize) -> Self {
        let renderer = ClassicRenderer::new(gpu, options).unwrap();
        let target = renderer.create_target(size).unwrap();
        let offscreen = OffscreenTarget::with_device(gpu, size, options).unwrap();
        Self {
            gpu: gpu.clone(),
            renderer,
            target,
            offscreen,
        }
    }

    fn render(
        &mut self,
        scene: Scene,
        quads: &[Quad<'_>],
        defaults: MaterialDefaults,
        settings: PassSettings,
    ) -> RgbaImage {
        let buffers: Vec<_> = quads
            .iter()
            .map(|quad| {
                let indexed = !quad.indices.is_empty();
                let pipeline = self.offscreen.options().color_pipeline;
                let vertices: Vec<_> = quad
                    .vertices
                    .iter()
                    .copied()
                    .flat_map(|mut vertex| {
                        vertex.colour = pipeline.decode_rgba(vertex.colour);
                        vertex.to_bytes()
                    })
                    .collect();
                let indices: Vec<_> = quad.indices.iter().copied().flat_map(u16::to_le_bytes).collect();
                (
                    buffer(&self.gpu, &vertices, wgpu::BufferUsages::VERTEX),
                    indexed.then(|| buffer(&self.gpu, &indices, wgpu::BufferUsages::INDEX)),
                )
            })
            .collect();
        let mut frame = self.renderer.begin_frame(scene, defaults, settings);
        for (quad, (vertices, indices)) in quads.iter().zip(&buffers) {
            let range =
                indices
                    .as_ref()
                    .map_or(DrawRange::Vertices(0..quad.vertices.len() as u32), |indices| {
                        DrawRange::Indices(IndexDraw {
                            buffer: indices.slice(..),
                            format: wgpu::IndexFormat::Uint16,
                            range: 0..quad.indices.len() as u32,
                            base_vertex: 0,
                        })
                    });
            frame
                .submit_with_base_op(
                    Draw {
                        vertices: vertices.slice(..),
                        range,
                        material: &quad.material,
                        textures: &MaterialViews {
                            first: quad.first.view.clone(),
                            second: quad.second.view.clone(),
                        },
                        model: quad.model,
                        sort_position: quad.position,
                        lights: &quad.lights,
                        kind: quad.kind,
                    },
                    quad.base_op,
                )
                .unwrap();
        }
        let [r, g, b, a] = CLEAR.map(f64::from);
        let mut recorded = Vec::new();
        let prepared = self
            .target
            .prepare(frame, Color { r, g, b, a }, |stage, _| recorded.push(stage))
            .unwrap();
        assert_eq!(recorded, settings.order().collect::<Vec<_>>());
        self.offscreen
            .render(Color::TRANSPARENT, |pass| prepared.present(pass))
            .unwrap();
        self.offscreen.read_back().unwrap()
    }
}

fn reference<'a>(
    size: PixelSize,
    pipeline: ColourPipeline,
    scene: Scene,
    quads: impl IntoIterator<Item = &'a Quad<'a>>,
    defaults: &MaterialDefaults,
) -> RgbaImage {
    let clear = Vec4::from_array(cpu::authored_rgba(CLEAR, pipeline));
    let mut surface = cpu::Surface::new(size.width, size.height, pipeline, clear).unwrap();
    let scene = cpu::authored_scene(scene, pipeline);
    for quad in quads {
        let material = cpu::authored_material(quad.material.clone(), pipeline);
        let lights: Vec<_> = quad
            .lights
            .iter()
            .map(|&light| cpu::authored_light(light, pipeline))
            .collect();
        let vertices: Vec<_> = quad
            .vertices
            .iter()
            .map(|&vertex| {
                let colour = cpu::authored_rgba(vertex.colour, pipeline);
                cpu::vertex(Vertex { colour, ..vertex }, quad.model, &material, scene, &lights)
            })
            .collect();
        let state = cpu::TriangleMaterial {
            material: &material,
            defaults,
            first: quad.first.reference(),
            second: quad.second.reference(),
            fog: scene.fog,
        };
        if quad.indices.is_empty() {
            for &triangle in vertices.as_chunks::<3>().0 {
                surface.triangle_with_base_op(triangle, state, quad.base_op);
            }
        } else {
            for triangle in quad.indices.as_chunks::<3>().0 {
                surface.triangle_with_base_op(
                    triangle.map(|i| vertices[usize::from(i)]),
                    state,
                    quad.base_op,
                );
            }
        }
    }
    surface.image()
}

fn texture(gpu: &GpuDevice, pipeline: ColourPipeline, images: &[RgbaImage], srgb: bool) -> MaterialTexture {
    let base = &images[0];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let data: Vec<_> = images
        .iter()
        .flat_map(|image| image.rgba.iter().copied())
        .collect();
    let view = gpu
        .device()
        .create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("classic test texture"),
                size: wgpu::Extent3d {
                    width: base.width,
                    height: base.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: images.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if srgb {
                    pipeline.color_texture_format(format)
                } else {
                    format
                },
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::MipMajor,
            &data,
        )
        .create_view(&wgpu::TextureViewDescriptor::default());
    MaterialTexture {
        view,
        uv_scale: [1.0; 2],
    }
}

fn fixture<'a>(image: &'a [RgbaImage], view: &MaterialTexture, srgb: bool) -> Fixture<'a> {
    Fixture {
        image,
        view: Some(view.clone()),
        srgb,
    }
}

fn exact_image(name: &str, expected: &RgbaImage, actual: &RgbaImage, max: u8) {
    assert_matches_with_tolerance(
        name,
        expected,
        actual,
        Tolerance {
            min_matching_percent: 100,
            max_channel_error: max,
            max_mean_channel_error: 2,
        },
    )
    .unwrap();
}

fn light(kind: LightKind) -> Light {
    Light {
        kind,
        diffuse: [0.55, 0.38, 0.21],
        specular: [0.4, 0.25, 0.12],
        ambient: [0.09, 0.12, 0.15],
    }
}

fn sunlight() -> Light {
    light(LightKind::Directional {
        direction: Vec3::NEG_Z,
    })
}

const FACTORS: [BlendFactor; 10] = [
    BlendFactor::Zero,
    BlendFactor::One,
    BlendFactor::SrcColour,
    BlendFactor::InvSrcColour,
    BlendFactor::SrcAlpha,
    BlendFactor::InvSrcAlpha,
    BlendFactor::DstColour,
    BlendFactor::InvDstColour,
    BlendFactor::DstAlpha,
    BlendFactor::InvDstAlpha,
];
const COMPARISONS: [Comparison; 8] = [
    Comparison::Never,
    Comparison::Less,
    Comparison::Equal,
    Comparison::LessEqual,
    Comparison::Greater,
    Comparison::NotEqual,
    Comparison::GreaterEqual,
    Comparison::Always,
];

fn image(width: u32, height: u32, pixels: &[[u8; 4]]) -> RgbaImage {
    RgbaImage {
        width,
        height,
        rgba: pixels.iter().flatten().copied().collect(),
    }
}

fn check_pixel(expected: &RgbaImage, actual: &RgbaImage, x: usize, y: usize, tolerance: u8) {
    let i = (y * expected.width as usize + x) * 4;
    let expected = &expected.rgba[i..i + 4];
    let actual = &actual.rgba[i..i + 4];
    assert!(
        expected
            .iter()
            .zip(actual)
            .all(|(e, a)| e.abs_diff(*a) <= tolerance),
        "pixel ({x}, {y}): expected {expected:?}, got {actual:?}"
    );
}

#[test]
fn t_ren_02_classic_grid_in_both_colour_pipelines() {
    common::gpu_test("t_ren_02_classic_grid_in_both_colour_pipelines", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize {
            width: 256,
            height: 128,
        };
        let first = [image(
            2,
            2,
            &[
                [153, 68, 211, 112],
                [87, 205, 93, 255],
                [210, 107, 46, 0],
                [132, 160, 197, 184],
            ],
        )];
        let second = [image(
            2,
            2,
            &[
                [45, 165, 150, 210],
                [191, 89, 115, 77],
                [111, 223, 50, 133],
                [215, 192, 64, 24],
            ],
        )];
        let transparent = [image(1, 1, &[[151, 119, 75, 0]])];
        let opaque = [image(1, 1, &[[255; 4]])];
        let defaults = MaterialDefaults::default();
        for pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
            let options = RenderOptions {
                color_pipeline: pipeline,
                ..RenderOptions::default()
            };
            let mut harness = Harness::new(&gpu, options, size);
            let first_view = texture(&gpu, pipeline, &first, true);
            let second_view = texture(&gpu, pipeline, &second, false);
            let transparent_view = texture(&gpu, pipeline, &transparent, true);
            let opaque_view = texture(&gpu, pipeline, &opaque, true);
            for (fog_index, fog) in [
                None,
                Some(Fog {
                    mode: FogMode::Linear { start: 1.0, end: 5.0 },
                    measure: FogMeasure::Depth,
                    colour: [0.1, 0.43, 0.18],
                }),
                Some(Fog {
                    mode: FogMode::Exp { density: 0.23 },
                    measure: FogMeasure::Range,
                    colour: [0.07, 0.12, 0.45],
                }),
                Some(Fog {
                    mode: FogMode::Exp2 { density: 0.29 },
                    measure: FogMeasure::Depth,
                    colour: [0.5, 0.27, 0.11],
                }),
            ]
            .into_iter()
            .enumerate()
            {
                let mut scene = scene(size);
                scene.fog = fog;
                let mut quads = Vec::new();
                for i in 0..144usize {
                    let slot = i % 128;
                    let x = (slot % 16 * 16) as f32;
                    let y = (slot / 16 * 16) as f32;
                    let mut quad = quad(scene, size, [x, y, x + 16.0, y + 16.0], [1.75, 3.0, 2.0, 4.0]);
                    // The centre vertex lands at a pixel centre so the vertex tolerance can be checked.
                    let mut center = quad.vertices[0];
                    center.position = position(scene.camera, size, [x + 8.5, y + 8.5], 2.5);
                    center.uv0 = [0.47, 0.53];
                    center.uv1 = [0.53, 0.47];
                    quad.vertices.push(center);
                    quad.indices = FAN.to_vec();
                    for (j, vertex) in quad.vertices.iter_mut().enumerate() {
                        vertex.colour = [0.25 + j as f32 * 0.07, 0.4, 0.8 - j as f32 * 0.09, 0.51];
                    }
                    let p = Vec3::from_array(center.position) + Vec3::new(0.07, 0.13, 1.7);
                    let point = LightKind::Point {
                        position: p,
                        range: 2.0,
                        attenuation: [0.7, 0.15, 0.09],
                    };
                    let spot = LightKind::Spot {
                        position: p,
                        direction: Vec3::new(0.15, 0.0, -1.0),
                        range: 5.0,
                        attenuation: [0.9, 0.12, 0.05],
                        inner: 0.24,
                        outer: 1.2,
                        falloff: 1.7,
                    };
                    quad.lights = match i % 5 {
                        0 => Vec::new(),
                        1 => vec![sunlight()],
                        2 => vec![light(point)],
                        3 => vec![light(spot)],
                        _ => vec![sunlight(), light(point), light(spot)],
                    };
                    quad.material.diffuse = [0.63, 0.72, 0.48, 0.61];
                    quad.material.ambient = [0.33, 0.52, 0.14, 1.0];
                    quad.material.specular = [0.42, 0.2, 0.35, 1.0];
                    quad.material.emissive = [0.04, 0.07, 0.12, 1.0];
                    quad.material.specular_power = if i % 7 == 0 { 0.0 } else { 4.0 };
                    quad.material.lit = i % 5 != 0;
                    quad.material.colour_op =
                        [ColourOp::Modulate, ColourOp::Texture, ColourOp::Diffuse][i % 3];
                    quad.material.alpha_source = [
                        AlphaSource::Texture,
                        AlphaSource::Vertex,
                        AlphaSource::VertexTimesTexture,
                    ][(i / 3) % 3];
                    quad.material.fog = i % 7 != 1;
                    quad.first = fixture(&first, &first_view, true);
                    let extra = i.checked_sub(128);
                    let second_mode = if let Some(j) = extra {
                        // Check each base override with both textures, each alone, and neither.
                        quad.base_op = Some(
                            [
                                Texture2Mode::Add,
                                Texture2Mode::Modulate2x,
                                Texture2Mode::BlendByAlpha,
                                Texture2Mode::Modulate,
                            ][j / 4],
                        );
                        if j % 4 >= 2 {
                            quad.first.view = None;
                            quad.first.image = &[];
                        }
                        j.is_multiple_of(2).then_some(Texture2Mode::BlendByAlpha)
                    } else {
                        Texture2Mode::ALL.get(i % 5).copied()
                    };
                    if let Some(mode) = second_mode {
                        quad.material.texture2 = Some(SecondStage {
                            texture: "test/stage2.ktx2".to_owned(),
                            mode,
                            uv: [Texture2Uv::Uv0, Texture2Uv::Uv1, Texture2Uv::Reflection][(i / 5) % 3],
                        });
                        quad.second = fixture(&second, &second_view, false);
                    }
                    if i < 100 {
                        quad.material.blend = Blend::Factors {
                            src: FACTORS[i / 10],
                            dst: FACTORS[i % 10],
                        };
                    } else if let Some(&comparison) = COMPARISONS.get((i - 100) / 3) {
                        // Exact alpha endpoints cover below, equal and above the reference.
                        let case = (i - 100) % 3;
                        quad.material.alpha_source = AlphaSource::Texture;
                        quad.material.alpha_test =
                            Some(AlphaTest::Compare(comparison, if case == 1 { 1.0 } else { 0.5 }));
                        if case == 0 {
                            quad.first = fixture(&transparent, &transparent_view, true);
                        } else {
                            quad.first = fixture(&opaque, &opaque_view, true);
                        }
                    } else if i < 128 && i % 2 == 0 {
                        quad.material.alpha_test = Some(AlphaTest::Compare(Comparison::Greater, 0.32));
                    }
                    quads.push(quad);
                }
                // Keep the original viewport and sample positions for both sets of quads.
                for (page, quads) in quads.chunks(128).enumerate() {
                    let actual = harness.render(scene, quads, defaults, PassSettings::default());
                    let expected = reference(size, pipeline, scene, quads, &defaults);
                    exact_image(
                        &format!("t_ren_02_{pipeline:?}_{fog_index}_{page}"),
                        &expected,
                        &actual,
                        4,
                    );
                    for i in 0..quads.len() {
                        check_pixel(&expected, &actual, i % 16 * 16 + 8, i / 16 * 16 + 8, 2);
                    }
                }
            }
        }
    });
}

#[test]
fn t_ren_02_colour_operations_saturate_before_stage_one_and_skip_absent_textures() {
    common::gpu_test("t_ren_02_colour_operations", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(128, 64);
        let scene = scene(size);
        let pipeline = ColourPipeline::Gamma;
        let mut harness = Harness::new(&gpu, RenderOptions::default(), size);
        let first = [image(1, 1, &[[51, 153, 204, 153]])];
        let second = [image(1, 1, &[[102, 102, 102, 153]])];
        let first_view = texture(&gpu, pipeline, &first, false);
        let second_view = texture(&gpu, pipeline, &second, false);
        let defaults = MaterialDefaults::default();
        let diffuse = Vec3::new(0.1, 0.55, 0.8);
        let cases = [
            (ColourOp::Modulate, [0.02, 0.33, 0.64]),
            (ColourOp::Modulate2x, [0.04, 0.66, 1.0]),
            (ColourOp::Add, [0.3, 1.0, 1.0]),
            (ColourOp::AddSigned, [0.0, 0.65, 1.0]),
            (ColourOp::ModulateAdd, [0.12, 0.88, 1.0]),
            (ColourOp::Texture, [0.2, 0.6, 0.8]),
            (ColourOp::TextureSquared, [0.04, 0.36, 0.64]),
            (ColourOp::Diffuse, diffuse.to_array()),
        ];
        for &alpha_source in AlphaSource::ALL {
            let mut quads = Vec::new();
            let mut pixels = Vec::new();
            for (row, (has_first, has_second)) in [(true, true), (true, false), (false, true), (false, false)]
                .into_iter()
                .enumerate()
            {
                for (column, (op, saturated)) in cases.into_iter().enumerate() {
                    let x = (column * 16) as f32;
                    let y = (row * 16) as f32;
                    let mut draw = quad(scene, size, [x, y, x + 16.0, y + 16.0], [2.0; 4]);
                    draw.material.ambient = [0.0; 4];
                    draw.material.emissive = diffuse.extend(1.0).to_array();
                    draw.material.diffuse[3] = 0.4;
                    draw.material.colour_op = op;
                    draw.material.alpha_source = alpha_source;
                    draw.material.texture2 = Some(SecondStage {
                        texture: "second.ktx2".into(),
                        mode: Texture2Mode::BlendByAlpha,
                        uv: Texture2Uv::Uv0,
                    });
                    let mut rgb = diffuse;
                    let mut alpha = 0.4;
                    if has_first {
                        draw.first = fixture(&first, &first_view, false);
                        rgb = Vec3::from_array(saturated);
                        alpha = match alpha_source {
                            AlphaSource::Texture => 0.6,
                            AlphaSource::Vertex => 0.4,
                            AlphaSource::VertexTimesTexture => 0.24,
                        };
                    }
                    if has_second {
                        draw.second = fixture(&second, &second_view, false);
                        rgb = rgb.lerp(Vec3::splat(0.4), 0.6);
                    }
                    pixels.push(rgb.extend(alpha).to_array().map(|v| (v * 255.0).round() as u8));
                    quads.push(draw);
                }
            }
            let actual = harness.render(scene, &quads, defaults, PassSettings::default());
            let expected = reference(size, pipeline, scene, &quads, &defaults);
            exact_image(&format!("t_ren_02_{alpha_source:?}"), &expected, &actual, 1);
            for (i, pixel) in pixels.into_iter().enumerate() {
                let offset = ((i / 8 * 16 + 8) * size.width as usize + i % 8 * 16 + 8) * 4;
                for image in [&expected, &actual] {
                    let actual = &image.rgba[offset..offset + 4];
                    assert!(
                        actual.iter().zip(pixel).all(|(a, b)| a.abs_diff(b) <= 1),
                        "{alpha_source:?} case {i}: {actual:?} vs {pixel:?}"
                    );
                }
            }
        }
    });
}

fn check_normal_scaling(scale: f32, model: Mat4, name: &str) {
    let gpu = GpuDevice::headless().unwrap();
    let size = PixelSize {
        width: 32,
        height: 32,
    };
    let mut scene = scene(size);
    scene.ambient = [0.0; 3];
    let mut quad = quad(scene, size, [2.0, 2.0, 30.0, 30.0], [2.0; 4]);
    for vertex in &mut quad.vertices {
        vertex.position = model
            .inverse()
            .transform_point3(Vec3::from_array(vertex.position))
            .to_array();
        vertex.normal_scale = scale;
    }
    quad.model = model;
    quad.lights = vec![Light {
        diffuse: [0.8; 3],
        ambient: [0.0; 3],
        ..sunlight()
    }];
    let expected_red = (204.0 * (scale / model.z_axis.z).clamp(0.0, 1.0)).round() as u8;
    for (normalize, intensity) in [(false, expected_red), (true, 204)] {
        scene.lighting.normalize_normals = normalize;
        let defaults = MaterialDefaults::default();
        let actual = render(
            &gpu,
            RenderOptions::default(),
            size,
            scene,
            std::slice::from_ref(&quad),
            defaults,
            PassSettings::default(),
        );
        let expected = reference(size, ColourPipeline::Gamma, scene, [&quad], &defaults);
        exact_image(&format!("{name}_{normalize}"), &expected, &actual, 1);
        assert!(actual.rgba[(16 * 32 + 16) * 4].abs_diff(intensity) <= 1);
    }
}

#[test]
fn t_ren_03_inverse_transpose_normalization() {
    common::gpu_test("t_ren_03_inverse_transpose_normalization", || {
        check_normal_scaling(1.0, Mat4::from_scale(Vec3::new(1.0, 1.0, 2.0)), "t_ren_03");
    });
}

#[test]
fn t_ren_03_clamps_diffuse_with_normalization_off() {
    common::gpu_test("t_ren_03_clamps_diffuse_with_normalization_off", || {
        check_normal_scaling(1.0, Mat4::from_scale(Vec3::new(1.0, 1.0, 0.37)), "t_ren_03_clamp");
    });
}

#[test]
fn t_mesh_03_normal_scale_attribute() {
    common::gpu_test("t_mesh_03_normal_scale_attribute", || {
        check_normal_scaling(0.5, Mat4::IDENTITY, "t_mesh_03");
    });
}

#[test]
fn t_ren_04_transparent_sort_groups_distance_ties_and_depth() {
    common::gpu_test("t_ren_04_transparent_sort_groups_distance_ties_and_depth", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize {
            width: 64,
            height: 32,
        };
        let scene = scene(size);
        let rect = [2.0, 2.0, 62.0, 30.0];
        let mut quads = Vec::new();
        for (distance, colour, kind, group) in [
            (4.5, [1.0, 0.0, 0.0, 0.55], DrawKind::Effect, SortGroup::Normal),
            (2.0, [0.0, 1.0, 0.0, 0.60], DrawKind::Trail, SortGroup::First),
            (6.0, [0.0, 0.0, 1.0, 0.38], DrawKind::Shape, SortGroup::Normal),
            (6.0, [1.0, 0.5, 0.0, 0.25], DrawKind::Character, SortGroup::Normal),
            (4.0, [0.2, 0.3, 0.5, 1.0], DrawKind::Shape, SortGroup::Normal),
            (3.0, [0.6, 0.0, 0.6, 0.42], DrawKind::Shape, SortGroup::Normal),
        ] {
            let mut q = quad(scene, size, rect, [distance; 4]);
            q.kind = kind;
            q.material.lit = false;
            q.material.alpha_source = AlphaSource::Vertex;
            q.material.sort_group = group;
            q.material.depth_write = distance == 4.0 || distance == 3.0;
            q.material.depth_test = !matches!(kind, DrawKind::Trail | DrawKind::Effect);
            if distance != 4.0 {
                q.material.blend = Blend::Factors {
                    src: BlendFactor::SrcAlpha,
                    dst: BlendFactor::InvSrcAlpha,
                };
            }
            for v in &mut q.vertices {
                v.colour = colour;
            }
            quads.push(q);
        }
        // Both ties survive only on the right, past the opaque object's edge.
        quads[4] = quad(scene, size, [2.0, 2.0, 32.0, 30.0], [4.0; 4]);
        quads[4].material.lit = false;
        for v in &mut quads[4].vertices {
            v.colour = [0.2, 0.3, 0.5, 1.0];
        }
        let defaults = MaterialDefaults::default();
        let mut settings = PassSettings::default();
        settings.shared_transparent_effects = true;
        let expected = reference(
            size,
            ColourPipeline::Gamma,
            scene,
            [4, 1, 2, 3, 0, 5].map(|i| &quads[i]),
            &defaults,
        );
        let actual = render(
            &gpu,
            RenderOptions::default(),
            size,
            scene,
            &quads,
            defaults,
            settings,
        );
        exact_image("t_ren_04", &expected, &actual, 2);
        let separate = PassSettings::default();
        let expected = reference(
            size,
            ColourPipeline::Gamma,
            scene,
            [4, 1, 2, 3, 5, 0].map(|i| &quads[i]),
            &defaults,
        );
        let actual = render(
            &gpu,
            RenderOptions::default(),
            size,
            scene,
            &quads,
            defaults,
            separate,
        );
        exact_image("t_ren_04_separate_effects", &expected, &actual, 2);
        assert_eq!(
            separate.order().collect::<Vec<_>>(),
            [
                ScenePass::Sky,
                ScenePass::Terrain,
                ScenePass::Shapes,
                ScenePass::Characters,
                ScenePass::Water,
                ScenePass::Transparent,
                ScenePass::Effects,
                ScenePass::Weather,
                ScenePass::WorldUi,
                ScenePass::ScreenUi,
            ]
        );
    });
}

fn ktx2(width: u32, height: u32, format: PixelFormat, levels: &[&[u8]]) -> Vec<u8> {
    write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape: TextureShape::D2,
            payload: Payload::Native(format),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: Supercompression::None,
        levels,
        global_data: &[],
    })
    .unwrap()
}

fn cache(gpu: &GpuDevice, pipeline: ColourPipeline, assets: &[(&str, Vec<u8>)]) -> TextureCache {
    let assets: HashMap<AssetId, _> = assets
        .iter()
        .map(|(name, bytes)| (name.parse().unwrap(), bytes.clone()))
        .collect();
    let config = TextureCacheConfig {
        color_pipeline: pipeline,
        ..TextureCacheConfig::default()
    };
    TextureCache::new(gpu.clone(), config, move |id| {
        assets.get(id).cloned().ok_or("missing synthetic asset")
    })
    .unwrap()
}

fn upload(cache: &mut TextureCache) {
    // Blocks on worker results between frames and fails after the bound instead of spinning.
    cache.finish_pending(Duration::from_secs(30)).unwrap();
}

fn rgba_ktx2(levels: &[RgbaImage]) -> Vec<u8> {
    let base = &levels[0];
    let levels: Vec<_> = levels.iter().map(|level| level.rgba.as_slice()).collect();
    ktx2(base.width, base.height, PixelFormat::Rgba8, &levels)
}

fn named_texture(material: &mut Material, name: &str) {
    material.texture = TextureSource::Single(name.to_owned());
}

// T-REN-02, T-MESH-04 (REN-024, MESH-022): selection sends unresolved stages to the shader as absent.
#[test]
fn missing_material_textures_and_frames_are_absent() {
    common::gpu_test("missing_material_textures_and_frames_are_absent", || {
        let gpu = GpuDevice::headless().unwrap();
        let texels = [image(1, 1, &[[120, 60, 180, 170]])];
        let mut cache = cache(
            &gpu,
            ColourPipeline::Gamma,
            &[
                ("valid.ktx2", rgba_ktx2(&texels)),
                (
                    "valid.cstexseq",
                    b"frames = ['valid.ktx2', 'missing.ktx2']\nframe_rate = 2\nloop_mode = 'loop'\n".to_vec(),
                ),
            ],
        );
        let views = |cache: &mut TextureCache, first| {
            let mut material = Material::default();
            material.texture = first;
            material.texture2 = Some(SecondStage {
                texture: "missing.ktx2".into(),
                mode: Texture2Mode::Modulate2x,
                uv: Texture2Uv::Uv0,
            });
            MaterialTextures::load(&material, cache).unwrap()
        };
        let missing = views(&mut cache, TextureSource::Single("missing.ktx2".into()));
        let missing_sequence = views(&mut cache, TextureSource::Single("missing.cstexseq".into()));
        let sequence = views(&mut cache, TextureSource::Single("valid.cstexseq".into()));
        let frames = views(
            &mut cache,
            TextureSource::Frames {
                fps: 2.0,
                frames: vec![Some("valid.ktx2".into()), None],
            },
        );
        upload(&mut cache);
        for missing in [missing, missing_sequence] {
            let views = missing.views(&MaterialClock::default());
            assert!(views.first.is_none() && views.second.is_none());
        }
        for animated in [sequence, frames] {
            let mut clock = MaterialClock::default();
            assert!(animated.views(&clock).first.is_some());
            clock.advance(Duration::from_millis(500), &animated);
            let views = animated.views(&clock);
            assert!(views.first.is_none() && views.second.is_none());
        }
    });
}

#[test]
fn t_mesh_04_material_fields_and_animation_match_reference() {
    common::gpu_test("t_mesh_04_material_fields_and_animation_match_reference", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize {
            width: 128,
            height: 64,
        };
        let mut scene = scene(size);
        scene.fog = Some(Fog {
            mode: FogMode::Linear { start: 1.0, end: 9.0 },
            measure: FogMeasure::Depth,
            colour: [0.21, 0.19, 0.43],
        });
        let red = [image(1, 1, &[[135, 76, 58, 170]])];
        let blue = [image(1, 1, &[[40, 91, 186, 82]])];
        let mip0 = [
            [33, 162, 106, 0],
            [60, 120, 155, 125],
            [57, 101, 157, 255],
            [213, 156, 42, 173],
            [80, 161, 61, 55],
            [61, 143, 155, 133],
            [181, 113, 65, 143],
            [79, 133, 133, 199],
            [70, 171, 55, 117],
            [47, 153, 165, 132],
            [196, 127, 51, 172],
            [67, 149, 155, 188],
            [80, 123, 91, 255],
            [43, 145, 144, 54],
            [212, 122, 65, 157],
            [69, 131, 147, 172],
        ];
        let mips = [
            image(4, 4, &mip0),
            image(
                2,
                2,
                &[
                    [42, 186, 139, 162],
                    [79, 37, 196, 104],
                    [77, 78, 116, 118],
                    [28, 100, 204, 145],
                ],
            ),
            image(1, 1, &[[148, 55, 162, 135]]),
        ];
        let pipeline = ColourPipeline::Linear;
        let options = RenderOptions {
            color_pipeline: pipeline,
            ..RenderOptions::default()
        };
        let mut cache = cache(&gpu, pipeline, &[
        ("material/red.ktx2", rgba_ktx2(&red)),
        ("material/blue.ktx2", rgba_ktx2(&blue)),
        ("material/mips.ktx2", rgba_ktx2(&mips)),
        ("material/anim.cstexseq", b"frames = [\"material/red.ktx2\", \"material/blue.ktx2\"]\nframe_rate = 2\nloop_mode = \"ping-pong\"\n".to_vec()),
    ]);
        let mut base = Material::default();
        base.diffuse = [0.7, 0.37, 0.59, 0.64];
        base.ambient = [0.5, 0.61, 0.7, 0.9];
        base.specular = [0.33, 0.19, 0.1, 0.45];
        base.emissive = [0.06, 0.08, 0.06, 0.5];
        base.specular_power = 5.0;
        base.alpha_source = AlphaSource::VertexTimesTexture;
        named_texture(&mut base, "material/mips.ktx2");
        let defaults = MaterialDefaults {
            alpha_test: AlphaTest::Compare(Comparison::Greater, 0.2),
            filter: Filter::Point,
            mip_filter: MipFilter::Linear,
            lod_bias: -1.0,
            address: Address::Mirror,
        };

        let mut quads = Vec::new();
        let mut expected_order = Vec::new();
        let mut pending = Vec::new();
        for i in 0..16 {
            let x = (i % 8 * 16) as f32;
            let y = (i / 8 * 20) as f32;
            let mut q = quad(scene, size, [x, y, x + 16.0, y + 20.0], [2.0; 4]);
            q.material = base.clone();
            q.material.colour_op = [ColourOp::Modulate, ColourOp::Texture, ColourOp::Diffuse][i % 3];
            q.material.alpha_source = [
                AlphaSource::VertexTimesTexture,
                AlphaSource::Texture,
                AlphaSource::Vertex,
            ][i % 3];
            q.lights = vec![sunlight()];
            q.material.filter = if i % 2 == 0 { Some(Filter::Linear) } else { None };
            q.material.mip_filter = [None, Some(MipFilter::None), Some(MipFilter::Point)][i % 3];
            q.material.lod_bias = if i % 2 == 0 { Some(1.3) } else { None };
            q.material.address = [None, Some(Address::Wrap), Some(Address::Clamp)][i % 3];
            q.material.alpha_test = if i % 2 == 0 {
                Some(AlphaTest::Disabled)
            } else {
                None
            };
            q.material.fog = i % 2 != 0;
            q.material.depth_write = i % 2 == 0;
            q.material.two_sided = i == 7;
            if matches!(i, 6 | 7) {
                q.indices.reverse(); // identical back faces, with and without culling
            }
            if i == 5 {
                q.vertices = QUAD.map(|j| q.vertices[j as usize]).to_vec();
                q.indices.clear();
            }
            for v in &mut q.vertices {
                v.uv0 = [v.uv0[0] * 7.91 - 0.3, v.uv0[1] * 6.33 + 0.2];
            }
            let (time, first, second) = match i {
                8..=11 => {
                    q.material.colour_op = ColourOp::Modulate;
                    q.material.alpha_source = AlphaSource::VertexTimesTexture;
                    q.material.texture = TextureSource::Frames {
                        fps: 2.0,
                        frames: vec![
                            Some("material/red.ktx2".to_owned()),
                            None,
                            Some("material/blue.ktx2".to_owned()),
                        ],
                    };
                    match i {
                        8 => (0.2, red.as_slice(), &[][..]),
                        9 => (0.5, &[][..], &[][..]),
                        10 => (1.0, blue.as_slice(), &[][..]),
                        _ => (2.2, red.as_slice(), &[][..]),
                    }
                }
                12 => {
                    q.material.colour_op = ColourOp::Modulate;
                    named_texture(&mut q.material, "material/anim.cstexseq");
                    (0.5, blue.as_slice(), &[][..])
                }
                13..=15 => {
                    q.material.texture2 = Some(SecondStage {
                        texture: "material/anim.cstexseq".to_owned(),
                        mode: [
                            Texture2Mode::Add,
                            Texture2Mode::BlendByAlpha,
                            Texture2Mode::Modulate2x,
                        ][i - 13],
                        uv: [Texture2Uv::Uv1, Texture2Uv::Reflection, Texture2Uv::Uv0][i - 13],
                    });
                    q.material.alpha_test = Some(AlphaTest::Disabled);
                    if i == 13 {
                        q.material.blend = Blend::Factors {
                            src: BlendFactor::One,
                            dst: BlendFactor::InvSrcAlpha,
                        };
                        q.material.sort_group = SortGroup::First;
                    }
                    if i == 14 {
                        q.material.lit = false;
                        q.vertices
                            .iter_mut()
                            .for_each(|v| v.colour = [0.24, 0.28, 0.55, 0.6]);
                    }
                    let (time, frame) = if i == 13 {
                        (1.1, red.as_slice())
                    } else {
                        (0.75, blue.as_slice())
                    };
                    (time, mips.as_slice(), frame)
                }
                _ => (0.0, mips.as_slice(), &[][..]),
            };
            let textures = MaterialTextures::load(&q.material, &mut cache).unwrap();
            pending.push((textures, time, first, second));
            if i != 13 {
                expected_order.push(i);
            }
            quads.push(q);
        }
        upload(&mut cache);
        for (q, (textures, seconds, first, second)) in quads.iter_mut().zip(pending) {
            let mut clock = MaterialClock::default();
            // Split elapsed time to exercise per-instance accumulation and fractional overshoot.
            let elapsed = Duration::from_secs_f64(seconds);
            let half = elapsed / 2;
            clock.advance(half, &textures);
            clock.advance(elapsed - half, &textures);
            let views = textures.views(&clock);
            assert_eq!(views.first.is_some(), !first.is_empty());
            assert_eq!(views.second.is_some(), !second.is_empty());
            q.first = Fixture {
                image: first,
                view: views.first,
                srgb: true,
            };
            q.second = Fixture {
                image: second,
                view: views.second,
                srgb: true,
            };
        }
        for (left, depth_test) in [(0.0, true), (16.0, true), (32.0, false)] {
            let mut q = quad(scene, size, [left + 3.0, 3.0, left + 13.0, 17.0], [4.0; 4]);
            q.material.depth_test = depth_test;
            q.material.lit = false;
            q.vertices
                .iter_mut()
                .for_each(|v| v.colour = [0.05, 0.4, 0.05, 1.0]);
            expected_order.push(quads.len());
            quads.push(q);
        }
        expected_order.push(13);
        let expected = reference(
            size,
            pipeline,
            scene,
            expected_order.iter().map(|&i| &quads[i]),
            &defaults,
        );
        let actual = render(
            &gpu,
            options,
            size,
            scene,
            &quads,
            defaults,
            PassSettings::default(),
        );
        exact_image("t_mesh_04", &expected, &actual, 4);
    });
}

// BC1 uses two exact endpoint colours. The padding holds different texels from the image edge.
fn bc_mip(width: u32, height: u32, level: u32) -> (Vec<u8>, RgbaImage) {
    let blue = |x: u32, y: u32| (x + y * 2 + level).is_multiple_of(3);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.push(if blue(x, y) {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            });
        }
    }
    let mut compressed = Vec::new();
    for by in 0..height.div_ceil(4) {
        for bx in 0..width.div_ceil(4) {
            compressed.extend(0xf800_u16.to_le_bytes());
            compressed.extend(0x001f_u16.to_le_bytes());
            let mut indices = 0_u32;
            for i in 0..16 {
                let x = bx * 4 + i % 4;
                let y = by * 4 + i / 4;
                let index = if x < width && y < height {
                    blue(x, y)
                } else {
                    !blue(x.min(width - 1), y.min(height - 1))
                };
                indices |= u32::from(index) << (i * 2);
            }
            compressed.extend(indices.to_le_bytes());
        }
    }
    (compressed, image(width, height, &pixels))
}

#[test]
fn padded_bc_wrap_mirror_and_clamp_match_unpadded_rgba() {
    common::gpu_test("padded_bc_wrap_mirror_and_clamp_match_unpadded_rgba", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize {
            width: 96,
            height: 64,
        };
        let scene = scene(size);
        let (bc0, rgba0) = bc_mip(7, 5, 0);
        let (bc1, rgba1) = bc_mip(3, 2, 1);
        let (bc2, rgba2) = bc_mip(1, 1, 2);
        let mips = [rgba0, rgba1, rgba2];
        for pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
            let options = RenderOptions {
                color_pipeline: pipeline,
                ..RenderOptions::default()
            };
            let mut cache = cache(
                &gpu,
                pipeline,
                &[
                    (
                        "test/padded.ktx2",
                        ktx2(7, 5, PixelFormat::Bc1Rgb, &[&bc0, &bc1, &bc2]),
                    ),
                    ("test/unpadded.ktx2", rgba_ktx2(&mips)),
                ],
            );
            let material_textures = ["test/padded.ktx2", "test/unpadded.ktx2"].map(|id| {
                let mut material = Material::default();
                named_texture(&mut material, id);
                MaterialTextures::load(&material, &mut cache).unwrap()
            });
            upload(&mut cache);
            let [bc, rgba] = material_textures.map(|t| t.views(&MaterialClock::default()).first.unwrap());
            assert_eq!(bc.uv_scale, [7.0 / 8.0, 5.0 / 8.0]);
            assert_eq!(rgba.uv_scale, [1.0; 2]);
            let make_quads = |tex: &MaterialTexture| -> Vec<_> {
                [Address::Wrap, Address::Mirror, Address::Clamp]
                    .into_iter()
                    .enumerate()
                    .flat_map(|(i, address)| {
                        [Filter::Point, Filter::Linear]
                            .into_iter()
                            .enumerate()
                            .map(move |(j, filter)| {
                                let x = i as f32 * 32.0;
                                let y = j as f32 * 32.0;
                                let mut q = quad(scene, size, [x, y, x + 32.0, y + 32.0], [2.0; 4]);
                                q.material.colour_op = ColourOp::Texture;
                                q.material.address = Some(address);
                                q.material.filter = Some(filter);
                                q.material.mip_filter = Some(if j == 0 {
                                    MipFilter::None
                                } else {
                                    MipFilter::Linear
                                });
                                for v in &mut q.vertices {
                                    let u_scale = if j == 0 { 4.67 } else { 7.37 };
                                    v.uv0 = [u_scale * v.uv0[0] - 1.291, 5.17 * v.uv0[1] - 1.139];
                                }
                                q.first.view = Some(tex.clone());
                                q
                            })
                    })
                    .collect()
            };
            let defaults = MaterialDefaults::default();
            let draw = |quads: &[Quad<'_>]| {
                render(
                    &gpu,
                    options,
                    size,
                    scene,
                    quads,
                    defaults,
                    PassSettings::default(),
                )
            };
            // The unpadded RGBA texture is filtered by the GPU's texture units, the padded BC
            // texture by the shader's exact manual taps. They agree up to the GPU's filter-weight
            // rounding (see GPU_FILTER_LINEAR_ERROR and docs/render/shading.md).
            let reference = draw(&make_quads(&rgba));
            let actual = draw(&make_quads(&bc));
            let name = format!("padded_bc_{pipeline:?}");
            match pipeline {
                ColourPipeline::Gamma => exact_image(&name, &reference, &actual, 4),
                ColourPipeline::Linear => {
                    assert_matches_linear(&name, &reference, &actual, GPU_FILTER_LINEAR_ERROR).unwrap();
                }
            }

            // The check still catches padding bleed: sample the padded texture as if it were
            // unpadded, scaling the UVs and letting the GPU clamp at the physical edge, so taps
            // near and past the logical edge read the padding texels (the inverted colour).
            let naive = MaterialTexture {
                view: bc.view.clone(),
                uv_scale: [1.0; 2],
            };
            let clamp_quads = |tex: &MaterialTexture, scale: [f32; 2]| -> Vec<_> {
                [Filter::Point, Filter::Linear]
                    .into_iter()
                    .enumerate()
                    .map(|(j, filter)| {
                        let x = j as f32 * 48.0;
                        let mut q = quad(scene, size, [x, 0.0, x + 48.0, 64.0], [2.0; 4]);
                        q.material.colour_op = ColourOp::Texture;
                        q.material.address = Some(Address::Clamp);
                        q.material.filter = Some(filter);
                        q.material.mip_filter = Some(MipFilter::None);
                        for v in &mut q.vertices {
                            v.uv0 = [
                                (1.6 * v.uv0[0] - 0.3) * scale[0],
                                (1.6 * v.uv0[1] - 0.3) * scale[1],
                            ];
                        }
                        q.first.view = Some(tex.clone());
                        q
                    })
                    .collect()
            };
            let clamped_reference = draw(&clamp_quads(&rgba, [1.0; 2]));
            let bled = draw(&clamp_quads(&naive, bc.uv_scale));
            if pipeline == ColourPipeline::Linear {
                let bleed = compare_linear(&clamped_reference, &bled, GPU_FILTER_LINEAR_ERROR).unwrap();
                assert!(!bleed.matches, "padding bleed went unnoticed: {bleed:?}");
                assert!(bleed.max_linear_error >= 0.2, "{bleed:?}");
            }
            let gamma_tolerance = Tolerance {
                min_matching_percent: 100,
                max_channel_error: 4,
                max_mean_channel_error: 2,
            };
            assert!(
                !compare(&clamped_reference, &bled, gamma_tolerance)
                    .unwrap()
                    .matches
            );
            // The correct padded path matches the same clamp reference.
            let clamped = draw(&clamp_quads(&bc, [1.0; 2]));
            match pipeline {
                ColourPipeline::Gamma => {
                    exact_image(&format!("{name}_clamp"), &clamped_reference, &clamped, 4)
                }
                ColourPipeline::Linear => assert_matches_linear(
                    &format!("{name}_clamp"),
                    &clamped_reference,
                    &clamped,
                    GPU_FILTER_LINEAR_ERROR,
                )
                .unwrap(),
            }
        }
    });
}
