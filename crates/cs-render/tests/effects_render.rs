#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::time::Duration;

use cs_formats::mesh::{Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Comparison, Filter};
use cs_formats::texture::{self as tex, ColorSpace, PixelFormat, TextureInfo, TextureShape, WriteTexture};
use cs_platform::window::PixelSize;
use cs_profile::{MemorySource, Profile};
use cs_render::effects::EffectDraw;
use cs_render::material::{Material, MaterialDefaults, MaterialTexture, MaterialViews};
use cs_render::passes::{
    ClassicFrame, ClassicRenderer, Draw, DrawKind, DrawRange, PassSettings,
    categories::{CategoryImage, WorldCategory},
};
use cs_render::settings::ProfileSettings;
use cs_render::shading::Scene;
use cs_render::shading::{
    Camera, Fog, FogMeasure, FogMode, Light, LightKind, LightingSettings, Mat4, Vec3, Vertex,
};
use cs_render::testing::{
    GPU_FILTER_LINEAR_ERROR, assert_matches, assert_matches_linear, cpu_reference as cpu,
};
use cs_render::{
    ColourPipeline, GpuDevice, OffscreenTarget, RenderOptions, RgbaImage, TextureCache, TextureCacheConfig,
    wgpu,
};
use cs_world::effects::{EffectSettings, EffectSurface, EffectVertex, Primitive, TrailVertex};
use glam::{Vec2, Vec4};
use wgpu::util::DeviceExt as _;

const SIZE: PixelSize = PixelSize::new(96, 64);
const CLEAR: [f32; 4] = [0.06, 0.13, 0.23, 0.8];
const BLEND: u8 = 1;
const TWO_SIDED: u8 = 2;
const LIT: u8 = 4;
const NO_TEST: u8 = 8;
const NO_WRITE: u8 = 16;
const FOG: u8 = 32;
const CLAMP: u8 = 64;
const FIRST: u8 = 128;
const ALPHA_BLEND: Blend = Blend::Factors {
    src: BlendFactor::SrcAlpha,
    dst: BlendFactor::InvSrcAlpha,
};

fn scene() -> Scene {
    Scene {
        camera: Camera::perspective(
            Vec3::ZERO,
            Vec3::NEG_Z,
            Vec3::Y,
            std::f32::consts::FRAC_PI_2,
            SIZE.width as f32 / SIZE.height as f32,
            0.1,
            30.0,
        )
        .unwrap(),
        ambient: [0.7, 0.31, 0.24],
        fog: Some(Fog {
            mode: FogMode::Linear { start: 1.0, end: 8.0 },
            measure: FogMeasure::Depth,
            colour: [0.11, 0.21, 0.34],
        }),
        lighting: LightingSettings::default(),
    }
}

fn profile(shared: bool, untextured: bool, max: u32) -> Profile {
    let order = if shared {
        r#"pass_order = ["opaque", "water", "effects", "transparent", "weather"]"#
    } else {
        ""
    };
    load_profile(order, shared, untextured, max)
}

fn load_profile(order: &str, shared: bool, untextured: bool, max: u32) -> Profile {
    let empty = if untextured { "untextured" } else { "skip" };
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            r#"
            name = "effect-test"
            version = "0.1.0"
            profile_api = "1.0"
            [parts]
            values = ["effects", "render"]
        "#,
        )
        .with("profile/render.toml", format!("transparent_max = {max}\n{order}"))
        .with(
            "profile/effects.toml",
            format!("shared_transparent_pass = {shared}\nempty_frame = \"{empty}\""),
        );
    Profile::load(
        &source,
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    )
    .unwrap()
}

fn position(x: f32, y: f32, depth: f32) -> Vec3 {
    // The scene has a 90 degree vertical FOV and the same physical scale on both axes.
    Vec3::new((x - 48.0) * depth / 32.0, (32.0 - y) * depth / 32.0, -depth)
}

fn vertices([x0, y0, x1, y1]: [f32; 4], depth: f32, colour: [u8; 4]) -> [EffectVertex; 4] {
    [
        (x0, y0, 0.0, 0.0),
        (x1, y0, 1.0, 0.0),
        (x1, y1, 1.0, 1.0),
        (x0, y1, 0.0, 1.0),
    ]
    .map(|(x, y, u, v)| EffectVertex {
        position: position(x, y, depth),
        uv: Vec2::new(u, v),
        colour,
    })
}

fn surface(state: u8, sort_distance: f32) -> EffectSurface {
    EffectSurface {
        texture: None,
        state,
        src_factor: BlendFactor::SrcAlpha,
        dst_factor: BlendFactor::InvSrcAlpha,
        sort_distance,
    }
}

fn quad(rect: [f32; 4], depth: f32, colour: [u8; 4], state: u8, distance: f32) -> Primitive {
    Primitive::Quad {
        vertices: vertices(rect, depth, colour),
        surface: surface(state, distance),
        is_particle: false,
    }
}

fn texture(gpu: &GpuDevice, pipeline: ColourPipeline, image: &RgbaImage) -> MaterialTexture {
    let tex = gpu.device().create_texture_with_data(
        gpu.queue(),
        &wgpu::TextureDescriptor {
            label: Some("T-FXR-08 frame"),
            size: wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: pipeline.color_texture_format(wgpu::TextureFormat::Rgba8UnormSrgb),
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &image.rgba,
    );
    MaterialTexture {
        view: tex.create_view(&wgpu::TextureViewDescriptor::default()),
        uv_scale: [1.0; 2],
    }
}

struct Harness {
    renderer: ClassicRenderer,
    target: cs_render::passes::ClassicTarget,
    offscreen: OffscreenTarget,
}

impl Harness {
    fn new(gpu: &GpuDevice, pipeline: ColourPipeline) -> Self {
        let options = RenderOptions {
            color_pipeline: pipeline,
            ..RenderOptions::default()
        };
        let renderer = ClassicRenderer::new(gpu, options).unwrap();
        let target = renderer.create_target(SIZE).unwrap();
        let offscreen = OffscreenTarget::with_device(gpu, SIZE, options).unwrap();
        Self {
            renderer,
            target,
            offscreen,
        }
    }

    fn render<'a>(
        &'a mut self,
        settings: PassSettings,
        defaults: MaterialDefaults,
        lights: &[Light],
        draw: impl FnOnce(&mut ClassicFrame<'a>),
    ) -> RgbaImage {
        self.render_with_categories(settings, defaults, lights, draw).0
    }

    fn render_with_categories<'a>(
        &'a mut self,
        settings: PassSettings,
        defaults: MaterialDefaults,
        lights: &[Light],
        draw: impl FnOnce(&mut ClassicFrame<'a>),
    ) -> (RgbaImage, Option<CategoryImage>) {
        let mut frame = self
            .renderer
            .begin_frame_with_lights(scene(), defaults, settings, lights);
        draw(&mut frame);
        let [r, g, b, a] = CLEAR.map(f64::from);
        let stats = frame.stats();
        let prepared = self
            .target
            .prepare(frame, wgpu::Color { r, g, b, a }, |_, _| {})
            .unwrap();
        assert_eq!(prepared.stats(), stats);
        let categories = prepared.category_output();
        self.offscreen
            .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
            .unwrap();
        (
            self.offscreen.read_back().unwrap(),
            categories.map(|output| output.read_back().unwrap()),
        )
    }
}

fn draw_effects(frame: &mut ClassicFrame<'_>, primitives: &[Primitive]) {
    EffectDraw.draw(frame, primitives, |_| None, |_| None).unwrap();
}

fn compare(name: &str, expected: &cpu::Surface, actual: &RgbaImage, pipeline: ColourPipeline) {
    let expected = expected.image();
    assert_matches(name, &expected, actual).unwrap();
    if pipeline == ColourPipeline::Linear {
        assert_matches_linear(name, &expected, actual, GPU_FILTER_LINEAR_ERROR).unwrap();
    }
}

fn reference(pipeline: ColourPipeline) -> cpu::Surface {
    cpu::Surface::new(
        SIZE.width,
        SIZE.height,
        pipeline,
        cpu::authored_rgba(CLEAR, pipeline).into(),
    )
    .unwrap()
}

fn colour_material(blend: Blend) -> Material {
    let mut material = Material::default();
    material.lit = false;
    material.fog = false;
    material.colour_op = ColourOp::Diffuse;
    material.alpha_source = AlphaSource::Vertex;
    material.blend = blend;
    material
}

fn ref_triangles(
    image: &mut cpu::Surface,
    primitive: &Primitive,
    material: &Material,
    defaults: &MaterialDefaults,
    first: Option<cpu::Texture<'_>>,
    lights: &[Light],
) {
    let pipeline = image.pipeline();
    let scene = cpu::authored_scene(scene(), pipeline);
    let material = cpu::authored_material(material.clone(), pipeline);
    let lights: Vec<_> = lights
        .iter()
        .map(|&light| cpu::authored_light(light, pipeline))
        .collect();
    let input = |vertex| cpu::effect_vertex(vertex, Mat4::IDENTITY, &material, scene, &lights, pipeline);
    let state = cpu::TriangleMaterial {
        material: &material,
        defaults,
        first,
        second: None,
        fog: scene.fog,
    };
    match primitive {
        Primitive::Quad {
            vertices: [a, b, c, d],
            ..
        } => {
            image.triangle([*a, *c, *b].map(input), state);
            image.triangle([*a, *d, *c].map(input), state);
        }
        Primitive::GroundFan {
            vertices: [centre, ring @ ..],
            ..
        } => {
            for [a, b] in ring.array_windows() {
                image.triangle([*centre, *a, *b].map(input), state);
            }
        }
        _ => unreachable!(),
    }
}

fn ordinary_buffer(gpu: &GpuDevice, primitive: &Primitive, pipeline: ColourPipeline) -> wgpu::Buffer {
    let Primitive::Quad {
        vertices: [a, b, c, d],
        ..
    } = primitive
    else {
        unreachable!()
    };
    let contents: Vec<_> = [a, c, b, a, d, c]
        .into_iter()
        .flat_map(|vertex| {
            Vertex {
                position: vertex.position.to_array(),
                colour: pipeline.decode_rgba(vertex.colour.map(|v| f32::from(v) / 255.0)),
                ..Vertex::default()
            }
            .to_bytes()
        })
        .collect();
    gpu.device()
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("T-FXR-08 ordinary scene quad"),
            contents: &contents,
            usage: wgpu::BufferUsages::VERTEX,
        })
}

fn ordinary<'a>(frame: &mut ClassicFrame<'a>, buffer: &'a wgpu::Buffer, kind: DrawKind, distance: f32) {
    let mut material = colour_material(ALPHA_BLEND);
    material.depth_test = false;
    material.depth_write = false;
    frame
        .submit(Draw {
            vertices: buffer.slice(..),
            range: DrawRange::Vertices(0..6),
            material: &material,
            textures: &MaterialViews::default(),
            model: Mat4::IDENTITY,
            sort_position: Vec3::NEG_Z * distance,
            lights: &[],
            kind,
        })
        .unwrap();
}

fn solid_texture(gpu: &GpuDevice, pipeline: ColourPipeline, rgba: [u8; 4]) -> MaterialTexture {
    texture(
        gpu,
        pipeline,
        &RgbaImage {
            width: 1,
            height: 1,
            rgba: rgba.to_vec(),
        },
    )
}

#[test]
// REF-034 and Q-992. A dark glow texel leaves the shape's category intact.
fn f03_t_wrn_11_additive_object_effect_waits_for_later_opaque_shapes() {
    common::gpu_test(
        "f03_t_wrn_11_additive_object_effect_waits_for_later_opaque_shapes",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let pipeline = ColourPipeline::Gamma;
            let owner = ordinary_buffer(&gpu, &quad([8., 8., 44., 56.], 5.0, [255; 4], 0, 0.0), pipeline);
            let building = ordinary_buffer(&gpu, &quad([44., 8., 88., 56.], 5.0, [255; 4], 0, 0.0), pipeline);
            let grass = solid_texture(&gpu, pipeline, [16, 72, 32, 255]);
            let brick = solid_texture(&gpu, pipeline, [48, 64, 112, 255]);
            let halo = texture(
                &gpu,
                pipeline,
                &RgbaImage {
                    width: 4,
                    height: 1,
                    rgba: vec![0, 0, 0, 128, 80, 32, 16, 128, 80, 32, 16, 128, 80, 32, 16, 128],
                },
            );
            let unblended = quad([24., 10., 64., 16.], 4.0, [120, 72, 44, 255], NO_WRITE, 4.0);
            let mut glow = quad([16., 16., 80., 48.], 4.0, [255; 4], BLEND | FIRST, 4.0);
            if let Primitive::Quad { surface, .. } = &mut glow {
                surface.texture = Some("test/halo".into());
                surface.src_factor = BlendFactor::One;
                surface.dst_factor = BlendFactor::One;
            }
            // A normal-group effect behind the halo is tested against the halo's authored depth write.
            let behind = quad(
                [64., 24., 88., 40.],
                4.5,
                [32, 16, 208, 255],
                BLEND | NO_WRITE,
                4.5,
            );
            for shared in [false, true] {
                let profile = profile(shared, true, 64);
                let passes = PassSettings::from_profile(&profile)
                    .unwrap()
                    .with_world_categories(true);
                let defaults = MaterialDefaults {
                    filter: Filter::Point,
                    ..Default::default()
                };
                let (image, categories) =
                    Harness::new(&gpu, pipeline).render_with_categories(passes, defaults, &[], |frame| {
                        fn draw_shape<'a>(
                            frame: &mut ClassicFrame<'a>,
                            vertices: wgpu::BufferSlice<'a>,
                            texture: MaterialTexture,
                        ) {
                            let mut material = colour_material(Blend::Opaque);
                            material.colour_op = ColourOp::Modulate;
                            frame
                                .submit(Draw {
                                    vertices,
                                    range: DrawRange::Vertices(0..6),
                                    material: &material,
                                    textures: &MaterialViews {
                                        first: Some(texture),
                                        second: None,
                                    },
                                    model: Mat4::IDENTITY,
                                    sort_position: Vec3::NEG_Z * 5.0,
                                    lights: &[],
                                    kind: DrawKind::Shape,
                                })
                                .unwrap();
                        }
                        draw_shape(frame, owner.slice(..), grass.clone());
                        frame
                            .submit_object_effects(|frame| {
                                EffectDraw.draw(
                                    frame,
                                    &[unblended.clone(), glow.clone()],
                                    |id| (id == "test/halo").then(|| halo.clone()),
                                    |_| None,
                                )
                            })
                            .unwrap();
                        draw_shape(frame, building.slice(..), brick.clone());
                        EffectDraw
                            .draw(frame, std::slice::from_ref(&behind), |_| None, |_| None)
                            .unwrap();
                    });
                assert_rgb(&image, 32, 12, [120, 72, 44]);
                assert_rgb(&image, 52, 12, [48, 64, 112]);
                assert_rgb(&image, 32, 30, [96, 104, 48]);
                assert_rgb(&image, 52, 30, [128, 96, 128]);
                assert_rgb(&image, 72, 30, [128, 96, 128]);
                assert_rgb(&image, 84, 30, [32, 16, 208]);
                assert_rgb(&image, 20, 30, [16, 72, 32]);
                let categories = categories.unwrap();
                let at = |x, y: usize| categories.pixels[y * SIZE.width as usize + x];
                assert_eq!(at(20, 30), WorldCategory::Object);
                assert_eq!(at(32, 12), WorldCategory::Effect);
                assert_eq!(at(52, 12), WorldCategory::Object);
                assert_eq!(at(52, 30), WorldCategory::Effect);
            }
        },
    );
}

#[test]
fn f04_t_fxr_08_unlit_additive_particles_keep_their_hue_at_night() {
    common::gpu_test(
        "f04_t_fxr_08_unlit_additive_particles_keep_their_hue_at_night",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let texel = [192, 144, 56, 192];
            let key = [255, 128, 20, 170];
            for pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
                let texture = solid_texture(&gpu, pipeline, texel);
                let [one, src_alpha] = [BlendFactor::One, BlendFactor::SrcAlpha].map(|src| {
                    let rect = if src == BlendFactor::One {
                        [8., 8., 40., 56.]
                    } else {
                        [56., 8., 88., 56.]
                    };
                    let mut primitive = with_texture(quad(rect, 4.0, key, BLEND | NO_WRITE, 4.0));
                    particle(&mut primitive);
                    if let Primitive::Quad { surface, .. } = &mut primitive {
                        surface.src_factor = src;
                        surface.dst_factor = BlendFactor::One;
                    }
                    primitive
                });
                let mut harness = Harness::new(&gpu, pipeline);
                let dark = Vec4::new(0.012, 0.012, 0.012, 1.0);
                let mut scene = scene();
                scene.ambient = [0.015; 3];
                let mut frame =
                    harness
                        .renderer
                        .begin_frame(scene, MaterialDefaults::default(), PassSettings::default());
                EffectDraw
                    .draw(&mut frame, &[one, src_alpha], |_| Some(texture.clone()), |_| None)
                    .unwrap();
                let d = f64::from(dark.x);
                let prepared = harness
                    .target
                    .prepare(
                        frame,
                        wgpu::Color {
                            r: d,
                            g: d,
                            b: d,
                            a: 1.0,
                        },
                        |_, _| {},
                    )
                    .unwrap();
                harness
                    .offscreen
                    .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                    .unwrap();
                let image = harness.offscreen.read_back().unwrap();
                let source =
                    cpu::decode_texel(texel, true, pipeline) * cpu::decode_texel(key, true, pipeline);
                let background = if pipeline == ColourPipeline::Gamma {
                    cpu::decode_texel([3, 3, 3, 255], false, pipeline)
                } else {
                    cpu::authored_rgba(dark.to_array(), pipeline).into()
                };
                for (x, weight) in [(24, 1.0), (72, source.w)] {
                    let [r, g, b, _] = cpu::display_pixel(background + source * weight, pipeline);
                    assert_rgb(&image, x, 30, [r, g, b]);
                }
            }
        },
    );
}

#[test]
fn f04_t_fxr_08_one_one_halo_uses_profile_colour_pipeline_and_fog() {
    common::gpu_test(
        "f04_t_fxr_08_one_one_halo_uses_profile_colour_pipeline_and_fog",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let ktx = tex::write(&WriteTexture {
                info: TextureInfo {
                    width: 1,
                    height: 1,
                    shape: TextureShape::D2,
                    payload: tex::Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Srgb,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: tex::Metadata::default(),
                },
                supercompression: tex::Supercompression::None,
                levels: &[&[96, 64, 32, 128]],
                global_data: &[],
            })
            .unwrap();
            for (colour_setting, unfogged, fogged) in [
                ("", [128, 88, 48], [80, 56, 32]),
                ("color_pipeline = 'linear'", [101, 70, 38], [76, 52, 29]),
            ] {
                let profile = load_profile(colour_setting, false, false, 64);
                let pipeline = ProfileSettings::from_profile(&profile).unwrap().color_pipeline;
                let asset = ktx.clone();
                let mut cache = TextureCache::new(
                    gpu.clone(),
                    TextureCacheConfig {
                        color_pipeline: pipeline,
                        ..TextureCacheConfig::default()
                    },
                    move |_| Ok::<_, std::convert::Infallible>(asset.clone()),
                )
                .unwrap();
                let handle = cache.load("test/halo.ktx2".parse().unwrap());
                cache.finish_pending(Duration::from_secs(30)).unwrap();
                let texture = MaterialTexture {
                    view: handle.view(),
                    uv_scale: [1.0; 2],
                };
                let mut scene = scene();
                scene.ambient = [0.015; 3];
                scene.fog = Some(Fog {
                    mode: FogMode::Linear { start: 2.0, end: 6.0 },
                    measure: FogMeasure::Depth,
                    colour: [0.0; 3],
                });
                let halos = [(8., 255, 0), (36., 63, 0), (64., 63, FOG)].map(|(left, alpha, fog)| {
                    let mut halo = quad(
                        [left, 8., left + 24., 56.],
                        4.0,
                        [255, 255, 255, alpha],
                        BLEND | fog,
                        4.0,
                    );
                    if let Primitive::Quad { surface, .. } = &mut halo {
                        surface.texture = Some("test/halo.ktx2".into());
                        surface.src_factor = BlendFactor::One;
                        surface.dst_factor = BlendFactor::One;
                    }
                    halo
                });
                let mut harness = Harness::new(&gpu, pipeline);
                let mut frame = harness.renderer.begin_frame(
                    scene,
                    MaterialDefaults::default(),
                    PassSettings::from_profile(&profile).unwrap(),
                );
                EffectDraw
                    .draw(&mut frame, &halos, |_| Some(texture.clone()), |_| None)
                    .unwrap();
                let [r, g, b, a] = cpu::decode_texel([32, 24, 16, 255], false, pipeline)
                    .to_array()
                    .map(f64::from);
                let prepared = harness
                    .target
                    .prepare(frame, wgpu::Color { r, g, b, a }, |_, _| {})
                    .unwrap();
                harness
                    .offscreen
                    .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                    .unwrap();
                let image = harness.offscreen.read_back().unwrap();
                for (x, expected) in [(20, unfogged), (48, unfogged), (76, fogged)] {
                    assert_rgb(&image, x, 30, expected);
                }
            }
        },
    );
}

fn assert_rgb(image: &RgbaImage, x: usize, y: usize, expected: [u8; 3]) {
    let start = (y * image.width as usize + x) * 4;
    let actual = &image.rgba[start..start + 3];
    assert!(
        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
        "pixel ({x}, {y}): {actual:?} != {expected:?}"
    );
}

#[test]
fn t_fxr_08_separate_and_shared_order_and_budget() {
    common::gpu_test("t_fxr_08_separate_and_shared_order_and_budget", || {
        let gpu = GpuDevice::headless().unwrap();
        let rect = [11.0, 8.0, 85.0, 51.0];
        let transparent = BLEND | NO_TEST | NO_WRITE;
        let [a, shape, b, first, tie, trail, far, rejected] = [
            (2.0, [219, 22, 10, 108], transparent, 5.0),
            (4.0, [11, 224, 31, 119], transparent, 5.0),
            (7.0, [31, 10, 204, 103], transparent, -20.0),
            (3.0, [190, 155, 12, 150], transparent | FIRST, -50.0),
            (6.0, [8, 67, 209, 88], transparent, 5.0),
            (9.0, [49, 236, 217, 116], transparent, 9.0),
            (2.5, [250, 118, 184, 121], transparent, 100.0),
            (3.5, [255, 22, 23, 255], transparent | FIRST, 200.0),
        ]
        .map(|(depth, colour, flags, distance)| quad(rect, depth, colour, flags, distance));
        let opaque = quad([13.0, 9.0, 44.0, 30.0], 4.0, [37, 69, 128, 199], 0, 0.0);
        let ordinary_shape = ordinary_buffer(&gpu, &shape, ColourPipeline::Linear);
        let ordinary_trail = ordinary_buffer(&gpu, &trail, ColourPipeline::Linear);
        let defaults = MaterialDefaults::default();
        let mut blended = colour_material(ALPHA_BLEND);
        blended.depth_test = false;
        blended.depth_write = false;
        let opaque_material = colour_material(Blend::Opaque);
        for shared in [false, true] {
            let profile = profile(shared, true, 64);
            let effects = EffectSettings {
                primitive_limit: 5,
                ..EffectSettings::default()
            };
            let settings = PassSettings::from_profile_with_effects(&profile, effects).unwrap();
            let pipeline = ColourPipeline::Linear;
            let actual = Harness::new(&gpu, pipeline).render(settings, defaults, &[], |frame| {
                draw_effects(frame, std::slice::from_ref(&a));
                ordinary(frame, &ordinary_shape, DrawKind::Shape, 5.0);
                for primitive in [&b, &first, &tie] {
                    draw_effects(frame, std::slice::from_ref(primitive));
                }
                ordinary(frame, &ordinary_trail, DrawKind::Trail, 9.0);
                for primitive in [&far, &rejected, &opaque] {
                    draw_effects(frame, std::slice::from_ref(primitive));
                }
                assert_eq!(
                    frame.stats().sorted_primitives_dropped,
                    if shared { 3 } else { 1 }
                );
            });
            let mut expected = reference(pipeline);
            let mut draw = |primitive: &Primitive| {
                let material = if std::ptr::eq(primitive, &opaque) {
                    &opaque_material
                } else {
                    &blended
                };
                ref_triangles(&mut expected, primitive, material, &defaults, None, &[]);
            };
            if shared {
                [&opaque, &first, &a, &shape, &tie, &b]
                    .into_iter()
                    .for_each(&mut draw);
            } else {
                [&trail, &shape, &opaque, &first, &far, &a, &tie, &b]
                    .into_iter()
                    .for_each(&mut draw);
            }
            compare(
                &format!("t_fxr_08_order_shared_{shared}"),
                &expected,
                &actual,
                pipeline,
            );
        }
    });
}

#[test]
fn t_fxr_08_shared_profile_requires_effects_before_transparent() {
    let invalid = load_profile("", true, false, 64);
    let error = PassSettings::from_profile(&invalid).unwrap_err();
    assert_eq!(
        error.to_string(),
        "render.pass_order must place effects before transparent for effects.shared_transparent_pass"
    );
}

fn with_texture(mut primitive: Primitive) -> Primitive {
    match &mut primitive {
        Primitive::Quad { surface, .. } | Primitive::GroundFan { surface, .. } => {
            surface.texture = Some("test/frame".into());
        }
        _ => unreachable!(),
    }
    primitive
}

fn ground() -> Primitive {
    let points = [
        (38.25, 24.125),
        (8.0, 6.0),
        (8.0, 24.125),
        (8.0, 43.0),
        (38.25, 43.0),
        (71.0, 43.0),
        (71.0, 24.125),
        (71.0, 6.0),
        (38.25, 6.0),
        (8.0, 6.0),
    ];
    with_texture(Primitive::GroundFan {
        vertices: points.map(|(x, y)| EffectVertex {
            position: position(x, y, 3.0),
            uv: Vec2::new((x - 8.0) / 42.0 - 0.25, (y - 6.0) / 37.0),
            colour: [11, 182, 246, 174],
        }),
        surface: surface(LIT | FOG | CLAMP, 0.0),
    })
}

fn reverse_quad(primitive: &mut Primitive) {
    if let Primitive::Quad { vertices, .. } = primitive {
        vertices.swap(1, 3);
    }
}

fn particle(primitive: &mut Primitive) {
    if let Primitive::Quad { is_particle, .. } = primitive {
        *is_particle = true;
    }
}

#[test]
fn t_fxr_08_effect_materials_and_empty_frames() {
    common::gpu_test("t_fxr_08_effect_materials_and_empty_frames", || {
        let gpu = GpuDevice::headless().unwrap();
        let lights = [Light {
            kind: LightKind::Directional {
                direction: Vec3::NEG_Z,
            },
            diffuse: [0.9, 0.8, 0.7],
            ambient: [0.19, 0.32, 0.13],
            specular: [1.0; 3],
        }];
        let fan = ground();
        let empty_board = quad([3.0, 3.0, 89.0, 56.0], 5.0, [214, 42, 73, 192], 0, 0.0);
        let mut empty_opaque_particle = quad([5.0, 6.0, 92.0, 58.0], 2.0, [25, 255, 76, 255], 0, 0.0);
        particle(&mut empty_opaque_particle);
        let mut empty_blended_particle = quad(
            [14.25, 21.0, 64.25, 59.0],
            1.5,
            [147, 58, 188, 151],
            BLEND | NO_WRITE,
            3.0,
        );
        particle(&mut empty_blended_particle);
        let wrap = with_texture(quad(
            [49.0, 14.0, 91.0, 35.0],
            8.0,
            [180, 203, 124, 204],
            NO_TEST | NO_WRITE,
            0.0,
        ));
        let mut cutout = with_texture(quad([41.0, 36.0, 93.0, 47.0], 2.0, [20, 45, 210, 30], 0, 0.0));
        let mut culled = with_texture(quad([19.0, 10.0, 91.0, 18.0], 1.9, [250, 10, 80, 210], 0, 0.0));
        reverse_quad(&mut culled);
        let mut two_sided = with_texture(quad(
            [6.0, 11.0, 36.0, 21.0],
            2.1,
            [243, 30, 95, 218],
            TWO_SIDED | NO_WRITE,
            0.0,
        ));
        reverse_quad(&mut two_sided);
        let mut blended = with_texture(quad(
            [43.0, 38.0, 87.0, 60.0],
            4.5,
            [70, 30, 41, 167],
            BLEND | NO_TEST | NO_WRITE | CLAMP,
            9.0,
        ));
        if let Primitive::Quad { surface, .. } = &mut blended {
            surface.src_factor = BlendFactor::One;
        }
        // An empty-frame policy only applies when the frame has no asset ID.
        if let Primitive::Quad { surface, .. } = &mut cutout {
            surface.texture = Some("test/cutout".into());
        }
        let missing = with_texture(quad([4.0, 4.0, 92.0, 57.0], 1.0, [250; 4], 0, 0.0));
        let mut missing = missing;
        if let Primitive::Quad { surface, .. } = &mut missing {
            surface.texture = Some("test/unavailable".into());
        }

        let mips = [RgbaImage {
            width: 2,
            height: 2,
            rgba: vec![
                247, 60, 173, 177, 47, 208, 130, 241, 38, 82, 245, 239, 206, 174, 65, 209,
            ],
        }];
        let tex = cpu::Texture {
            mips: &mips,
            srgb: true,
        };
        let submitted = [
            blended.clone(),
            fan.clone(),
            empty_blended_particle.clone(),
            empty_board.clone(),
            wrap.clone(),
            culled,
            two_sided.clone(),
            cutout,
            missing,
            empty_opaque_particle,
        ];
        let mut unlit = colour_material(Blend::Opaque);
        unlit.colour_op = ColourOp::Modulate;
        unlit.alpha_source = AlphaSource::VertexTimesTexture;
        unlit.address = Some(Address::Wrap);
        let mut lit = unlit.clone();
        lit.lit = true;
        lit.ambient = [0.5, 0.5, 0.5, 1.0];
        lit.address = Some(Address::Clamp);
        lit.fog = true;
        let mut wrap_material = unlit.clone();
        wrap_material.depth_test = false;
        wrap_material.depth_write = false;
        let mut two_sided_material = unlit;
        two_sided_material.two_sided = true;
        two_sided_material.depth_write = false;
        let mut blend_material = wrap_material.clone();
        blend_material.address = Some(Address::Clamp);
        blend_material.blend = Blend::Factors {
            src: BlendFactor::One,
            dst: BlendFactor::InvSrcAlpha,
        };
        let empty_opaque_material = colour_material(Blend::Opaque);
        let mut empty_blend_material = colour_material(ALPHA_BLEND);
        empty_blend_material.depth_write = false;

        let defaults = MaterialDefaults {
            alpha_test: AlphaTest::Compare(Comparison::Greater, 0.32),
            filter: Filter::Linear,
            // Effect state explicitly controls addressing regardless of the profile.
            address: Address::Clamp,
            ..Default::default()
        };
        for pipeline in [ColourPipeline::Linear, ColourPipeline::Gamma] {
            let view = texture(&gpu, pipeline, &mips[0]);
            for empty in [false, true] {
                let settings = PassSettings::from_profile(&profile(false, empty, 64)).unwrap();
                let actual = Harness::new(&gpu, pipeline).render(settings, defaults, &lights, |frame| {
                    EffectDraw
                        .draw(
                            frame,
                            &submitted,
                            |id| match id {
                                "test/frame" | "test/cutout" => Some(view.clone()),
                                _ => None,
                            },
                            |_| None,
                        )
                        .unwrap();
                    assert_eq!(frame.stats().sorted_primitives_dropped, 0);
                });
                let mut expected = reference(pipeline);
                ref_triangles(&mut expected, &fan, &lit, &defaults, Some(tex), &lights);
                if empty {
                    ref_triangles(
                        &mut expected,
                        &empty_board,
                        &empty_opaque_material,
                        &defaults,
                        None,
                        &lights,
                    );
                }
                ref_triangles(
                    &mut expected,
                    &wrap,
                    &wrap_material,
                    &defaults,
                    Some(tex),
                    &lights,
                );
                ref_triangles(
                    &mut expected,
                    &two_sided,
                    &two_sided_material,
                    &defaults,
                    Some(tex),
                    &lights,
                );
                ref_triangles(
                    &mut expected,
                    &blended,
                    &blend_material,
                    &defaults,
                    Some(tex),
                    &lights,
                );
                if empty {
                    ref_triangles(
                        &mut expected,
                        &empty_blended_particle,
                        &empty_blend_material,
                        &defaults,
                        None,
                        &lights,
                    );
                }
                compare(
                    &format!("t_fxr_08_materials_{pipeline:?}_{empty}"),
                    &expected,
                    &actual,
                    pipeline,
                );
            }
        }
    });
}

#[test]
fn t_fxr_08_line_list_after_effects_and_depth_without_writes() {
    common::gpu_test(
        "t_fxr_08_line_list_after_effects_and_depth_without_writes",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let make_line = |depth, y, head, tail| {
                [
                    TrailVertex {
                        position: position(7.0, y, depth),
                        colour: head,
                    },
                    TrailVertex {
                        position: position(89.0, y, depth),
                        colour: tail,
                    },
                ]
            };
            let near = make_line(3.0, 26.5, [251, 22, 58, 173], [153, 90, 245, 43]);
            let far = make_line(6.0, 26.5, [8, 174, 225, 32], [34, 248, 79, 232]);
            let rect = quad([20.0, 9.0, 44.0, 51.0], 2.0, [123, 68, 23, 255], 0, 0.0);
            let overlay = quad(
                [4.0, 18.0, 92.0, 43.0],
                7.0,
                [46, 84, 171, 185],
                BLEND | NO_TEST | NO_WRITE,
                7.0,
            );
            let submitted = [
                Primitive::LineTrail { vertices: near },
                rect.clone(),
                overlay.clone(),
                Primitive::LineTrail { vertices: far },
            ];
            let defaults = MaterialDefaults::default();
            let pipeline = ColourPipeline::Linear;
            let mut overlay_material = colour_material(ALPHA_BLEND);
            overlay_material.depth_test = false;
            overlay_material.depth_write = false;
            let mut expected = reference(pipeline);
            ref_triangles(
                &mut expected,
                &rect,
                &colour_material(Blend::Opaque),
                &defaults,
                None,
                &[],
            );
            ref_triangles(&mut expected, &overlay, &overlay_material, &defaults, None, &[]);
            expected.line_trail(near, scene().camera, &defaults);
            expected.line_trail(far, scene().camera, &defaults);
            for shared in [false, true] {
                let profile = profile(shared, true, 64);
                let effects = EffectSettings {
                    primitive_limit: 1,
                    ..EffectSettings::default()
                };
                let settings = PassSettings::from_profile_with_effects(&profile, effects).unwrap();
                let actual = Harness::new(&gpu, pipeline).render(settings, defaults, &[], |frame| {
                    draw_effects(frame, &submitted);
                    assert_eq!(frame.stats().sorted_primitives_dropped, 0);
                });
                compare(
                    &format!("t_fxr_08_lines_shared_{shared}"),
                    &expected,
                    &actual,
                    pipeline,
                );
            }
        },
    );
}

#[test]
fn t_fxr_08_profile_budget_caps_both_sorted_passes_and_resets_each_frame() {
    common::gpu_test(
        "t_fxr_08_profile_budget_caps_both_sorted_passes_and_resets_each_frame",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let mut renderer = ClassicRenderer::new(&gpu, RenderOptions::default()).unwrap();
            let profile = profile(false, true, 64);
            let settings = PassSettings::from_profile_with_effects(
                &profile,
                EffectSettings {
                    primitive_limit: 100,
                    ..EffectSettings::default()
                },
            )
            .unwrap();
            let quad = quad([2.0, 2.0, 5.0, 5.0], 3.0, [0; 4], BLEND, 3.0);
            let shape = ordinary_buffer(&gpu, &quad, ColourPipeline::Gamma);
            {
                let mut frame = renderer.begin_frame(scene(), MaterialDefaults::default(), settings);
                for _ in 0..65 {
                    ordinary(&mut frame, &shape, DrawKind::Shape, 3.0);
                    draw_effects(&mut frame, std::slice::from_ref(&quad));
                }
                assert_eq!(frame.stats().sorted_primitives_dropped, 2);
            }
            let frame = renderer.begin_frame(scene(), MaterialDefaults::default(), settings);
            assert_eq!(frame.stats().sorted_primitives_dropped, 0);
        },
    );
}

#[test]
fn t_fxr_08_mesh_submissions_use_effect_material_and_geometry() {
    common::gpu_test(
        "t_fxr_08_mesh_submissions_use_effect_material_and_geometry",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let pipeline = ColourPipeline::Linear;
            let mips = [RgbaImage {
                width: 2,
                height: 1,
                rgba: vec![177, 117, 198, 198, 101, 210, 153, 231],
            }];
            let view = texture(&gpu, pipeline, &mips[0]);
            let vertices = vertices([10.0, 12.0, 40.0, 33.0], 4.0, [48, 170, 207, 204]);
            let bytes: Vec<_> = vertices
                .into_iter()
                .flat_map(|v| {
                    Vertex {
                        position: v.position.to_array(),
                        normal: [0.0, 0.0, 1.0],
                        uv0: v.uv.to_array(),
                        colour: pipeline.decode_rgba(v.colour.map(|c| f32::from(c) / 255.0)),
                        ..Vertex::default()
                    }
                    .to_bytes()
                    .into_iter()
                    .chain([0; cs_render::MeshVertexLayout::STRIDE - 60])
                })
                .collect();
            let buffer = gpu
                .device()
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("T-FXR-08 effect mesh vertices"),
                    contents: &bytes,
                    usage: wgpu::BufferUsages::VERTEX,
                });
            let indices: Vec<_> = [0u16, 2, 1, 0, 3, 2]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            let indices = gpu
                .device()
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("T-FXR-08 effect mesh indices"),
                    contents: &indices,
                    usage: wgpu::BufferUsages::INDEX,
                });
            let mut surface = surface(CLAMP, 4.0);
            surface.texture = Some("test/frame".into());
            let translation = Vec3::X * 5.0;
            let scroll = Vec2::new(0.25, 0.0);
            let submitted = [
                Primitive::MeshPart {
                    shape: "test/shape".into(),
                    part: 0,
                    world_from_mesh: Mat4::IDENTITY,
                    uv_offset: scroll,
                    lod: 2.0,
                    alpha: 123,
                    surface: surface.clone(),
                },
                Primitive::GlowLayer {
                    mesh: "test/glow".into(),
                    world_from_mesh: Mat4::from_translation(translation),
                    lod: 2.0,
                    surface: surface.clone(),
                },
            ];
            let defaults = MaterialDefaults::default();
            let actual =
                Harness::new(&gpu, pipeline).render(PassSettings::default(), defaults, &[], |frame| {
                    EffectDraw
                        .draw(
                            frame,
                            &submitted,
                            |_| Some(view.clone()),
                            |_| {
                                Some(cs_render::MeshDraw {
                                    vertex_buffer: &buffer,
                                    vertices: 0..4,
                                    indices: Some(cs_render::mesh::IndexDraw {
                                        buffer: &indices,
                                        format: wgpu::IndexFormat::Uint16,
                                        range: 0..6,
                                    }),
                                })
                            },
                        )
                        .unwrap();
                });
            let mut expected = reference(pipeline);
            let mut material = colour_material(Blend::Opaque);
            material.colour_op = ColourOp::Modulate;
            material.alpha_source = AlphaSource::VertexTimesTexture;
            material.address = Some(Address::Clamp);
            let texture = Some(cpu::Texture {
                mips: &mips,
                srgb: true,
            });
            for vertices in [
                vertices.map(|v| EffectVertex {
                    colour: [255, 255, 255, 123],
                    uv: v.uv + scroll,
                    ..v
                }),
                vertices.map(|v| EffectVertex {
                    position: v.position + translation,
                    ..v
                }),
            ] {
                let quad = Primitive::Quad {
                    vertices,
                    surface: surface.clone(),
                    is_particle: false,
                };
                ref_triangles(&mut expected, &quad, &material, &defaults, texture, &[]);
            }
            compare("t_fxr_08_meshes", &expected, &actual, pipeline);
        },
    );
}

#[test]
fn hud_014_character_text_is_depth_free_and_later_geometry_can_cover_it() {
    use cs_render::ui::UiRenderer;
    use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

    common::gpu_test(
        "hud_014_character_text_is_depth_free_and_later_geometry_can_cover_it",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let pipeline = ColourPipeline::default();
            let mut harness = Harness::new(&gpu, pipeline);
            let mut ui_renderer = UiRenderer::new(&gpu, harness.offscreen.options()).unwrap();
            let far = ordinary_buffer(
                &gpu,
                &quad([10.0, 10.0, 38.0, 26.0], 6.0, [0, 0, 255, 255], 0, 6.0),
                pipeline,
            );
            let near = ordinary_buffer(
                &gpu,
                &quad([24.0, 10.0, 38.0, 26.0], 4.0, [0, 255, 0, 255], 0, 4.0),
                pipeline,
            );
            let mut material = colour_material(Blend::Opaque);
            material.depth_test = true;
            material.depth_write = true;
            let list = UiDrawList {
                quads: vec![UiQuad {
                    texture: UiTexture::Solid,
                    rect: [10.0, 10.0, 38.0, 26.0],
                    uv: [0.0; 4],
                    colour: 0xffff0000,
                    filter: UiFilter::Point,
                }],
                ..Default::default()
            };
            let mut ui = ui_renderer.prepare(SIZE, &list, |_| None).unwrap();
            ui.set_character_ranges([(42, 0..1)].into());
            let mut frame =
                harness
                    .renderer
                    .begin_frame(scene(), MaterialDefaults::default(), PassSettings::default());
            let textures = MaterialViews::default();
            for (id, vertices) in [(42, &far), (43, &near)] {
                frame
                    .submit(Draw {
                        vertices: vertices.slice(..),
                        range: DrawRange::Vertices(0..6),
                        material: &material,
                        textures: &textures,
                        model: Mat4::IDENTITY,
                        sort_position: Vec3::ZERO,
                        lights: &[],
                        kind: DrawKind::Character,
                    })
                    .unwrap();
                frame.finish_character(id, &ui);
            }
            let scene = harness
                .target
                .prepare(frame, wgpu::Color::BLACK, |_, _| {})
                .unwrap();
            harness
                .offscreen
                .render_with_ui(wgpu::Color::BLACK, |pass| scene.present(pass), &ui)
                .unwrap();
            let pixels = harness.offscreen.read_back().unwrap().rgba;
            let at = |x| pixels.as_chunks::<4>().0[16 * SIZE.width as usize + x];
            assert_eq!(at(15), [255, 0, 0, 255]);
            assert_eq!(at(28), [0, 255, 0, 255]);
        },
    );
}
