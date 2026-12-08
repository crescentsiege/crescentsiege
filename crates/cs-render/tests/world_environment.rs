#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
#[path = "world_environment/reference.rs"]
mod reference;

use std::collections::HashMap;

use cs_formats::environment::{self as format, DEFAULT_DAY_LENGTH, SnowAddress};
use cs_formats::mesh::MipFilter;
use cs_platform::window::PixelSize;
use cs_render::material::{MaterialDefaults, MaterialTexture};
use cs_render::passes::{
    ClassicRenderer, ClassicTarget, PassSettings,
    categories::{CategoryImage, WorldCategory},
};
use cs_render::shading::{Camera, Scene};
use cs_render::testing::assert_matches;
use cs_render::world::sky::{EnvironmentRenderer, SkySettings};
use cs_render::{ColourPipeline, GpuDevice, OffscreenTarget, RenderOptions, RgbaImage, wgpu};
use cs_world::environment::{
    self as env, Environment, Frame, PresentationRandom, Settings, WeatherState, ZoneHolds,
};
use glam::{Mat4, Vec2, Vec3, camera::rh::proj::directx::orthographic};
use wgpu::util::DeviceExt as _;

const ENVIRONMENT: &str = r##"
format = 1

[sky]
sun_disc = "art/disc.ktx2"
sun_glow = "art/glow.ktx2"
sun_flare = "art/flare.ktx2"
moon = "art/moon.ktx2"
moon_size = 0.21
moon_grid = [2, 2]
clouds = ["art/cloud-0.ktx2", "art/cloud-1.ktx2", "art/cloud-2.ktx2", "art/cloud-3.ktx2"]
cloud_rotation = 0.41
cloud_scroll = [[0.019, -0.012], [0.057, 0.031]]
stars_max = 70

[initial]
sky_colour = "#38486BCD"
fog_colour = "#A9988542"
sun_disc = {colour = "#DF823AE0", size = 0.16}
sun_glow = {colour = "#95765890", size = 0.31}
sun_flare = {colour = "#826D7090", size = 0.069}
cloud_colour_1 = "#C59572BA"
cloud_colour_2 = "#B3D7E49D"
cloud_textures = [0, 1]
stars = 53

[[change]]
at = "00:00"
kind = "sky_colour"
duration = 0
colour = "#38486BCD"

[[change]]
at = "06:00"
kind = "sky_colour"
duration = 0
colour = "#7B5674E9"

[[change]]
at = "12:00"
kind = "sky_colour"
duration = 0
colour = "#598AC8FF"

[[change]]
at = "18:00"
kind = "sky_colour"
duration = 0
colour = "#897787DF"

[[change]]
at = "06:00"
kind = "cloud_textures"
duration = 12
textures = [2, 3]

[[change]]
at = "12:00"
kind = "cloud_textures"
duration = 12
textures = [0, 1]

[fog]
mode = "exp2"
measure = "range"
density = 0.017

[weather]
box = 20
fade_in = 0
rain_colours = ["#ADC0D523", "#D0DAEDC8"]
snow_texture = "art/snow.ktx2"
snow_border = "#E63578C4"
petal_textures = ["art/petal-0.ktx2", "art/petal-1.ktx2", "art/petal-2.ktx2"]

[[weather.preset]]
id = 1
role = "base"

[[weather.preset]]
id = 2
role = "clear"
rain = { density = [0.003, 0], fall = [2, 0], drift = [4, 0], drift_random = [0, 0], length = [2.6, 0] }

[[weather.preset]]
id = 3
role = "clear"
snow = { density = [0.002, 0], fall = [1, 0], drift = [0.6, 0], drift_random = [0.1, 0], size = [3.2, 0] }
petals = { density = [0.0025, 0], size = [4.3, 0], fall = [0.8, 0] }
"##;

fn asset() -> format::Environment {
    format::parse("synthetic.csenv", ENVIRONMENT.as_bytes(), DEFAULT_DAY_LENGTH).unwrap()
}

fn world_camera(eye: Vec3, direction: Vec3) -> env::Camera {
    env::Camera {
        eye: eye.as_dvec3().to_array(),
        look_at: (eye + direction).as_dvec3().to_array(),
        player: None,
    }
}

fn scene(camera: Camera) -> Scene {
    Scene {
        camera,
        lighting: Default::default(),
        ambient: [0.0; 3],
        fog: None,
    }
}

fn artwork() -> HashMap<&'static str, RgbaImage> {
    let entries = [
        ("art/disc.ktx2", [208, 104, 44, 117]),
        ("art/glow.ktx2", [59, 70, 101, 66]),
        ("art/flare.ktx2", [82, 120, 101, 98]),
        ("art/moon.ktx2", [150, 181, 119, 125]),
        ("art/cloud-0.ktx2", [126, 96, 135, 168]),
        ("art/cloud-1.ktx2", [93, 162, 103, 213]),
        ("art/cloud-2.ktx2", [182, 53, 77, 159]),
        ("art/cloud-3.ktx2", [79, 143, 194, 194]),
        ("art/snow.ktx2", [118, 185, 197, 201]),
        ("art/petal-0.ktx2", [183, 73, 90, 230]),
        ("art/petal-1.ktx2", [71, 160, 84, 205]),
        ("art/petal-2.ktx2", [188, 158, 77, 219]),
    ];
    entries
        .into_iter()
        .map(|(id, [r, g, b, a])| {
            let rgba = (0..4)
                .flat_map(|y| (0..4).flat_map(move |x| [r + x * 9, g - y * 11, b + y * 5, a - (x + y) * 5]))
                .collect();
            (
                id,
                RgbaImage {
                    width: 4,
                    height: 4,
                    rgba,
                },
            )
        })
        .collect()
}

struct Capture {
    offscreen: OffscreenTarget,
    renderer: ClassicRenderer,
    target: ClassicTarget,
    environment: EnvironmentRenderer,
    art: HashMap<&'static str, MaterialTexture>,
}

impl Capture {
    fn new([width, height]: [u32; 2], art: &HashMap<&'static str, RgbaImage>) -> Self {
        let size = PixelSize::new(width, height);
        let offscreen = OffscreenTarget::new(size).unwrap();
        let gpu = offscreen.gpu();
        let options = offscreen.options();
        let renderer = ClassicRenderer::new(gpu, options).unwrap();
        let target = renderer.create_target(size).unwrap();
        let environment = EnvironmentRenderer::new(gpu, options, SkySettings::default()).unwrap();
        let art = art.iter().map(|(id, image)| (*id, upload(gpu, image))).collect();
        Self {
            offscreen,
            renderer,
            target,
            environment,
            art,
        }
    }

    fn image(&mut self, camera: Camera, environment: &Frame<'_>, resolved: impl FnMut(&str)) -> RgbaImage {
        self.render(camera, environment, false, resolved).0
    }

    fn render(
        &mut self,
        camera: Camera,
        environment: &Frame<'_>,
        categories: bool,
        mut resolved: impl FnMut(&str),
    ) -> (RgbaImage, Option<CategoryImage>) {
        let defaults = MaterialDefaults {
            mip_filter: MipFilter::None,
            ..MaterialDefaults::default()
        };
        let frame = self.renderer.begin_frame(
            scene(camera),
            defaults,
            PassSettings::default().with_world_categories(categories),
        );
        let prepared = self
            .target
            .prepare_environment(
                frame,
                &mut self.environment,
                environment,
                |id| {
                    resolved(id);
                    self.art.get(id).cloned()
                },
                |_, _| {},
            )
            .unwrap();
        let categories = prepared.category_output();
        self.offscreen
            .render(wgpu::Color::TRANSPARENT, |pass| prepared.present(pass))
            .unwrap();
        (
            self.offscreen.read_back().unwrap(),
            categories.map(|output| output.read_back().unwrap()),
        )
    }
}

fn upload(gpu: &GpuDevice, image: &RgbaImage) -> MaterialTexture {
    let texture = gpu.device().create_texture_with_data(
        gpu.queue(),
        &wgpu::TextureDescriptor {
            label: Some("synthetic environment texture"),
            size: wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &image.rgba,
    );
    MaterialTexture {
        view: texture.create_view(&Default::default()),
        uv_scale: [1.0; 2],
    }
}

#[test]
fn ren_010_environment_clear_uses_the_working_colour_space() {
    common::gpu_test("ren_010_environment_clear_uses_the_working_colour_space", || {
        let gpu = GpuDevice::headless().unwrap();
        let eye = Vec3::ZERO;
        let camera = Camera::perspective(eye, Vec3::NEG_Z, Vec3::Y, 1.0, 1.0, 0.1, 100.0).unwrap();
        let environment = Environment::load(
            asset(),
            Settings::default(),
            0.0,
            ZoneHolds::default(),
            None,
            world_camera(eye, Vec3::NEG_Z),
            &mut PresentationRandom::new(42),
        )
        .unwrap();
        let frame = environment.frame(100.0);
        for color_pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
            let options = RenderOptions {
                color_pipeline,
                ..RenderOptions::default()
            };
            let mut renderer = EnvironmentRenderer::new(&gpu, options, SkySettings::default()).unwrap();
            let clear = renderer
                .prepare(
                    camera,
                    PixelSize::new(32, 32),
                    &frame,
                    &MaterialDefaults::default(),
                    |_| None,
                )
                .unwrap()
                .clear_colour();
            let expected =
                cs_render::testing::cpu_reference::decode_texel(frame.sky_colour.0, true, color_pipeline);
            for (actual, expected) in [clear.r, clear.g, clear.b, clear.a]
                .into_iter()
                .zip(expected.to_array())
            {
                assert!((actual - f64::from(expected)).abs() < 1e-7);
            }
        }
    });
}

#[test]
fn ref_034_environment_clears_and_draws_sky_categories() {
    common::gpu_test("ref_034_environment_clears_and_draws_sky_categories", || {
        let mut capture = Capture::new([112, 70], &artwork());
        let eye = Vec3::new(13.0, -5.0, 25.0);
        let camera = Camera::perspective(eye, eye + Vec3::NEG_Z, Vec3::Y, 1.17, 1.6, 0.45, 36.0).unwrap();
        let mut random = PresentationRandom::new(46);
        let environment = Environment::load(
            asset(),
            Settings::default(),
            0.0,
            ZoneHolds::default(),
            None,
            world_camera(eye, Vec3::NEG_Z),
            &mut random,
        )
        .unwrap();
        let frame = environment.frame(36.0);
        let (baseline, disabled) = capture.render(camera, &frame, false, |_| {});
        let (image, categories) = capture.render(camera, &frame, true, |_| {});
        assert!(disabled.is_none());
        assert_eq!(image.rgba, baseline.rgba);
        let categories = categories.unwrap();
        assert_eq!(categories.pixels.len(), 112 * 70);
        assert!(
            categories
                .pixels
                .into_iter()
                .all(|category| category == WorldCategory::Sky)
        );
    });
}

#[test]
fn t_wrn_07_sky_matches_cpu_at_four_times_in_eight_directions() {
    common::gpu_test("t_wrn_07", || {
        let pixels = [112, 70];
        let art = artwork();
        let mut capture = Capture::new(pixels, &art);
        let directions = [
            Vec3::new(0.0, 0.2, -1.0),
            Vec3::new(1.0, 2.6, -1.0),
            Vec3::new(1.0, 0.16, 0.0),
            Vec3::new(1.0, 0.46, 1.0),
            Vec3::new(0.0, 0.23, 1.0),
            Vec3::new(-1.0, 1.5, 1.0),
            Vec3::new(-1.0, 0.14, 0.0),
            Vec3::new(-1.0, -0.23, -1.0),
        ];
        let eye = Vec3::new(13.0, -5.0, 25.0);
        let update_camera = world_camera(eye, Vec3::NEG_Z);
        let mut fading = [false; 2];
        for (time, seconds, phase) in [
            (0.0, 0.0, 4),
            (21600.0, 2.0, 1),
            (43200.0, 8.0, 6),
            (64800.0, 0.0, 3),
        ] {
            let mut asset = asset();
            asset.initial.moon_phase = phase;
            let mut random = PresentationRandom::new(46);
            let mut env = Environment::load(
                asset,
                Settings::default(),
                0.0,
                ZoneHolds::default(),
                None,
                update_camera,
                &mut random,
            )
            .unwrap();
            env.set_time(time).unwrap();
            env.advance(seconds, update_camera, &mut random).unwrap();
            let env = env.frame(36.0);
            for (ever_faded, layer) in fading.iter_mut().zip(env.clouds) {
                *ever_faded |= layer
                    .incoming
                    .is_some_and(|blend| (0.05..0.95).contains(&blend.alpha));
            }
            for (i, offset) in directions.into_iter().enumerate() {
                let camera = Camera::perspective(eye, eye + offset, Vec3::Y, 1.17, 1.6, 0.45, 36.0)
                    .unwrap()
                    .with_pixel_center_offset(PixelSize::new(pixels[0], pixels[1]), 0.21);
                let horizontal = (offset * Vec3::new(1.0, 0.0, 1.0)).normalize();
                for quirk in [false, true] {
                    let star_size = if phase % 2 == 0 { 1.0 } else { 2.75 };
                    capture.environment.settings = SkySettings {
                        panel_axis_quirk: quirk,
                        star_size,
                        ..SkySettings::default()
                    };
                    let actual = capture.image(camera, &env, |_| {});
                    let forward = if quirk && offset.x == 0.0 {
                        Vec3::NEG_Z
                    } else {
                        horizontal
                    };
                    let expected = reference::SkyCase {
                        camera,
                        forward,
                        pixels,
                        square_cull: false,
                        star_size,
                        art: &art,
                    }
                    .image(&env);
                    assert_matches(&format!("t_wrn_07_{time}_{i}_{quirk}"), &expected, &actual).unwrap();
                }
            }
            if time == 0.0 {
                let heading = Camera::perspective(eye, eye + Vec3::X, Vec3::Y, 1.17, 1.6, 0.45, 4.8).unwrap();
                let down =
                    Camera::perspective(eye, eye - Vec3::Y, Vec3::NEG_Z, 1.17, 1.6, 0.45, 4.8).unwrap();
                for quirk in [false, true] {
                    capture.environment.settings = SkySettings {
                        panel_axis_quirk: quirk,
                        ..SkySettings::default()
                    };
                    capture.image(heading, &env, |_| {});
                    let actual = capture.image(down, &env, |_| {});
                    let expected = reference::SkyCase {
                        camera: down,
                        forward: if quirk { Vec3::NEG_Z } else { Vec3::X },
                        pixels,
                        square_cull: false,
                        star_size: 1.0,
                        art: &art,
                    }
                    .image(&env);
                    assert_matches(&format!("t_wrn_07_vertical_{quirk}"), &expected, &actual).unwrap();
                }
            }
        }
        assert_eq!(fading, [true, true]);
    });
}

#[test]
fn t_wrn_08_sun_squares_at_viewport_edges_and_behind_camera() {
    common::gpu_test("t_wrn_08", || {
        let pixels = [160, 90];
        let viewport = Vec2::new(160.0, 90.0);
        let art = artwork();
        let mut capture = Capture::new(pixels, &art);
        let eye = Vec3::new(2.0, 4.0, -3.0);
        let camera = Camera::perspective(eye, eye - Vec3::Z, Vec3::Y, 1.0, 16.0 / 9.0, 0.5, 40.0).unwrap();
        let mut random = PresentationRandom::new(10);
        let env = Environment::load(
            asset(),
            Settings::default(),
            0.0,
            ZoneHolds::default(),
            None,
            world_camera(eye, Vec3::NEG_Z),
            &mut random,
        )
        .unwrap();
        let mut frame = env.frame(40.0);
        frame.sun_parts[0].size = 0.108; // Half-size truncates from 8.64 to 8 pixels.
        frame.sun_parts[1].size = 0.0;
        frame.sun_parts[2].size = 0.0;
        frame.moon.size = 0.0;
        frame.star_count = 0;
        for layer in &mut frame.clouds {
            layer.alpha = 0.0;
        }
        let cases = [
            ("left_visible", -5.1, 45.0, false, [true, true]),
            ("left_culled", -9.8, 45.0, false, [false, false]),
            ("right_visible", 164.4, 45.0, false, [true, true]),
            ("right_culled", 169.4, 45.0, false, [false, false]),
            ("top_visible", 80.0, -5.1, false, [true, true]),
            ("top_culled", 80.0, -9.8, false, [false, false]),
            ("bottom_visible", 80.0, 94.4, false, [true, true]),
            ("bottom_culled", 80.0, 99.4, false, [false, true]),
            ("square_bottom", 80.0, 167.6, false, [false, true]),
            ("past_square", 80.0, 169.4, false, [false, false]),
            ("behind", 80.0, 45.0, true, [false, false]),
        ];
        for (label, x, y, behind, expected_draw) in cases {
            let shift = (Vec2::new(x, y) + 0.5) / viewport * 2.0 - 1.0;
            let projection = Mat4::from_translation(Vec3::new(shift.x, -shift.y, 0.0)) * camera.projection;
            let camera = Camera { projection, ..camera };
            frame.sun_direction = if behind { Vec3::Z } else { Vec3::NEG_Z }.to_array();
            for (quirk, resolve) in [false, true].into_iter().zip(expected_draw) {
                capture.environment.settings.sun_cull_square = quirk;
                let mut disc = 0;
                let actual =
                    capture.image(camera, &frame, |id| disc += usize::from(id == frame.sky.sun_disc));
                assert_eq!(disc, usize::from(resolve), "{label} with square cull {quirk}");
                let expected = reference::SkyCase {
                    camera,
                    forward: Vec3::NEG_Z,
                    pixels,
                    square_cull: quirk,
                    star_size: 1.0,
                    art: &art,
                }
                .image(&frame);
                assert_matches(&format!("t_wrn_08_{label}_{quirk}"), &expected, &actual).unwrap();
            }
        }
    });
}

fn start_weather(preset: u8, address: SnowAddress, weather_fog: bool, eye: Vec3) -> Environment {
    let mut data = asset();
    data.sky.moon_size = 0.0;
    data.initial.sun_disc.size = 0.0;
    data.initial.sun_glow.size = 0.0;
    data.initial.sun_flare.size = 0.0;
    data.initial.stars = 0;
    data.initial.cloud_colour_1.0[3] = 0;
    data.initial.cloud_colour_2.0[3] = 0;
    data.weather.snow_address = address;
    let mut random = PresentationRandom::new(9236);
    let update_camera = world_camera(eye, Vec3::NEG_Z);
    let mut env = Environment::load(
        data,
        Settings {
            weather_fog,
            ..Settings::default()
        },
        0.0,
        ZoneHolds::default(),
        None,
        update_camera,
        &mut random,
    )
    .unwrap();
    env.receive_weather(
        WeatherState {
            preset,
            intensity: 65.0,
        },
        &mut random,
    )
    .unwrap();
    env.advance(0.36, update_camera, &mut random).unwrap();
    env
}

#[test]
fn t_wrn_09_seeded_rain_snow_petals_and_nine_tiles_match_cpu() {
    common::gpu_test("t_wrn_09", || {
        let pixels = [208, 208];
        let art = artwork();
        let mut capture = Capture::new(pixels, &art);
        let centre = Vec3::new(-10.0, 0.0, 30.0);
        let eye = centre + Vec3::Y * 55.0;
        let mut camera = Camera::perspective(eye, centre, Vec3::NEG_Z, 1.05, 1.0, 10.0, 110.0).unwrap();
        camera.projection = orthographic(-33.0, 33.0, -33.0, 33.0, 10.0, 110.0);
        let rain = start_weather(2, SnowAddress::Clamp, false, centre);
        let frame = rain.frame(110.0);
        assert_eq!(frame.particles().count(), 24);
        let expected = reference::rain(&frame, camera, pixels);
        let actual = capture.image(camera, &frame, |_| {});
        assert_matches("t_wrn_09_rain", &expected, &actual).unwrap();
        // Count changed pixels inside each tile, away from lines extending across a seam.
        let [w, h] = pixels;
        for row in 0..3 {
            for column in 0..3 {
                let centre_x = w as i32 / 2 + (column - 1) * 63;
                let centre_y = h as i32 / 2 + (row - 1) * 63;
                let count = |image: &RgbaImage| {
                    (centre_y - 25..centre_y + 25)
                        .flat_map(|y| {
                            (centre_x - 25..centre_x + 25)
                                .map(move |x| (y as u32 * w + x as u32) as usize * 4)
                        })
                        .filter(|&i| image.rgba[i..i + 4] != frame.sky_colour.0)
                        .count()
                };
                assert!(count(&expected) >= 70);
                assert!(
                    count(&expected).abs_diff(count(&actual)) <= 18,
                    "tile {column},{row}"
                );
            }
        }

        let eye = centre + Vec3::new(0.0, 49.0, 24.0);
        let mut camera = Camera::perspective(eye, centre, Vec3::Y, 1.05, 1.0, 10.0, 110.0).unwrap();
        camera.projection = orthographic(-39.0, 39.0, -48.0, 30.0, 10.0, 110.0);
        for (address, fog) in [
            (SnowAddress::Wrap, false),
            (SnowAddress::Clamp, false),
            (SnowAddress::Border, false),
            (SnowAddress::Border, true),
        ] {
            let env = start_weather(3, address, fog, centre);
            let frame = env.frame(110.0);
            assert_eq!(frame.particles().count(), 35);
            let expected = reference::weather_triangles(
                &frame,
                scene(camera),
                pixels,
                capture.offscreen.options().color_pipeline,
                &art,
            );
            let actual = capture.image(camera, &frame, |_| {});
            assert_matches(&format!("t_wrn_09_{address:?}_{fog}"), &expected, &actual).unwrap();
            let painted = expected
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|&&p| p != frame.sky_colour.0)
                .count();
            assert!(
                painted >= 1600,
                "weather reference contains {painted} particle pixels"
            );
        }
    });
}
