#![allow(clippy::indexing_slicing, clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::time::Duration;

use cs_formats::mesh::{Address, Blend, BlendFactor, Filter, MipFilter, Sampling};
use cs_formats::terrain::{
    Cell, ColourMap, Header, LayerBlend, LightMap, NO_TILE, Sphere, Terrain, WaterBody, WaterKind,
    WaterVertex,
};
use cs_formats::texture::{
    self, ColorSpace, Metadata, Packed16, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
    WriteTexture,
};
use cs_platform::window::PixelSize;
use cs_render::material::{Material, MaterialDefaults};
use cs_render::passes::{ClassicFrame, ClassicRenderer, ClassicTarget, PassSettings};
use cs_render::resources::AssetId;
use cs_render::shading::{Camera, Fog, FogMeasure, FogMode, Light, LightKind, Mat4, Scene, Vec3, Vertex};
use cs_render::testing::{GPU_FILTER_LINEAR_ERROR, assert_matches_linear, cpu_reference as cpu};
use cs_render::world::terrain::{
    DetailLevel, PatchWindow, TerrainDetail, TerrainDraw, TerrainRenderSettings, ViewDistanceRange,
    WorldView, view_distance,
};
use cs_render::world::water::{MissingCaustics, WaterDraw};
use cs_render::{
    Color, ColourPipeline, GpuDevice, OffscreenTarget, RenderOptions, RgbaImage, TextureCache,
    TextureCacheConfig,
};
use cs_world::terrain::Terrain as WorldTerrain;
use cs_world::water::WaterSettings;
use glam::{Vec2, Vec4};

const PIPELINE: ColourPipeline = ColourPipeline::Linear;
const CLEAR: Vec4 = Vec4::new(0.09, 0.14, 0.24, 1.0);
fn clear_pixel() -> Vec4 {
    cpu::authored_rgba(CLEAR.to_array(), PIPELINE).into()
}

const DIFFUSE: [f32; 3] = [0.24, 0.31, 0.39];
const AMBIENT: [f32; 3] = [0.16, 0.12, 0.08];
const LIGHT: Light = Light {
    kind: LightKind::Directional {
        direction: Vec3::NEG_Y,
    },
    diffuse: DIFFUSE,
    specular: [0.0; 3],
    ambient: [0.0; 3],
};
const ALPHA_BLEND: Blend = Blend::Factors {
    src: BlendFactor::SrcAlpha,
    dst: BlendFactor::InvSrcAlpha,
};

fn terrain(side: u32) -> Terrain {
    Terrain {
        header: Header {
            samples_per_side: side,
            cell_size: 1.0,
            origin: [0.0; 2],
            layer_blend: LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: vec![0.0; (side * side) as usize],
        normals: None,
        cells: vec![
            Cell {
                tiles: [NO_TILE; 2],
                orientations: [0; 2],
                colour_map_cell: false,
            };
            ((side - 1) * (side - 1)) as usize
        ],
        tiles: None,
        colour_map: None,
        light_map: None,
        water: None,
    }
}

fn drawable(asset: Terrain, cache: &mut TextureCache) -> TerrainDraw {
    TerrainDraw::new(WorldTerrain::new(asset, Default::default()).unwrap(), cache).unwrap()
}

fn down_camera(x: f32, z: f32, y: f32, far: f32) -> Camera {
    let eye = Vec3::new(x, y, z);
    Camera::perspective(eye, eye + Vec3::NEG_Y, Vec3::NEG_Z, 1.23, 1.0, 0.1, far).unwrap()
}

fn orthographic(camera: Camera, x: [f32; 2], z: [f32; 2]) -> Camera {
    Camera {
        projection: glam::camera::rh::proj::directx::orthographic(
            x[0] - camera.eye.x,
            x[1] - camera.eye.x,
            camera.eye.z - z[1],
            camera.eye.z - z[0],
            0.1,
            camera.far,
        ),
        ..camera
    }
}

fn scene(camera: Camera) -> Scene {
    Scene {
        camera,
        ambient: AMBIENT,
        fog: None,
        lighting: Default::default(),
    }
}

struct GpuFrames {
    gpu: GpuDevice,
    renderer: ClassicRenderer,
    target: ClassicTarget,
    offscreen: OffscreenTarget,
}

impl GpuFrames {
    fn new(size: PixelSize) -> Self {
        let gpu = GpuDevice::headless().unwrap();
        let options = RenderOptions {
            color_pipeline: PIPELINE,
            ..Default::default()
        };
        let renderer = ClassicRenderer::new(&gpu, options).unwrap();
        let target = renderer.create_target(size).unwrap();
        let offscreen = OffscreenTarget::with_device(&gpu, size, options).unwrap();
        Self {
            gpu,
            renderer,
            target,
            offscreen,
        }
    }

    fn draw<'a>(
        &'a mut self,
        scene: Scene,
        clear: Vec4,
        submit: impl FnOnce(&mut ClassicFrame<'a>),
    ) -> RgbaImage {
        let mut frame =
            self.renderer
                .begin_frame(scene, MaterialDefaults::default(), PassSettings::default());
        submit(&mut frame);
        let [r, g, b, a] = clear.to_array().map(f64::from);
        let prepared = self
            .target
            .prepare(frame, Color { r, g, b, a }, |_, _| {})
            .unwrap();
        self.offscreen
            .render(Color::TRANSPARENT, |pass| prepared.present(pass))
            .unwrap();
        self.offscreen.read_back().unwrap()
    }
}

fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            rgba.extend(pixel(x, y));
        }
    }
    RgbaImage { rgba, width, height }
}

fn ktx2(format: PixelFormat, width: u32, height: u32, levels: &[&[u8]]) -> Vec<u8> {
    texture::write(&WriteTexture {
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

fn rgba_ktx2(image: &RgbaImage) -> Vec<u8> {
    ktx2(PixelFormat::Rgba8, image.width, image.height, &[&image.rgba])
}

fn cache(gpu: &GpuDevice, assets: &[(&str, Vec<u8>)]) -> TextureCache {
    let assets: HashMap<AssetId, _> = assets
        .iter()
        .map(|(name, bytes)| (name.parse().unwrap(), bytes.clone()))
        .collect();
    TextureCache::new(
        gpu.clone(),
        TextureCacheConfig {
            color_pipeline: PIPELINE,
            ..Default::default()
        },
        move |id: &AssetId| {
            assets
                .get(id)
                .cloned()
                .ok_or_else(|| std::io::Error::other("missing test asset"))
        },
    )
    .unwrap()
}

fn sample(image: &RgbaImage, uv: Vec2, address: Address, srgb: bool) -> Vec4 {
    cpu::Texture {
        mips: std::slice::from_ref(image),
        srgb,
    }
    .sample(
        uv,
        0.0,
        Sampling {
            address,
            filter: Filter::Linear,
            mip_filter: MipFilter::None,
            lod_bias: 0.0,
        },
        PIPELINE,
    )
    .unwrap()
}

fn check(name: &str, expected: &RgbaImage, actual: &RgbaImage) {
    assert_matches_linear(name, expected, actual, GPU_FILTER_LINEAR_ERROR + 1.0 / 255.0).unwrap();
}

#[test]
fn wrn_001_recomputes_the_far_plane_from_live_settings() {
    let range = ViewDistanceRange::default();
    assert_eq!(view_distance(None, range, 1.0, 1.0), 512.0);
    assert_eq!(view_distance(Some(65.0), range, 0.11, 0.5), 12.5);
    assert_eq!(view_distance(Some(250.0), range, 10.0, 0.5), 375.0);
    assert_eq!(view_distance(Some(177.0), range, 0.75, 0.8), 105.6);
    assert_eq!(view_distance(Some(190.0), range, 0.75, 0.8), 113.6);
}

#[test]
fn wrn_030_culling_checks_radial_distance_and_frustum_separately() {
    let camera = orthographic(down_camera(4.0, 4.0, 48.0, 50.0), [0.0, 8.0], [0.0, 8.0]);
    let view = WorldView::new(camera);
    let visible = |centre, radius| view.visible(&Sphere { centre, radius });
    assert!(visible([4.0, 0.0, 4.0], 0.0));
    assert!(visible([8.5, 0.0, 4.0], 1.0));
    assert!(!visible([9.0, 0.0, 4.0], 1.0));
    assert!(!visible([4.0, 49.0, 4.0], 0.5));
    // The widened projection contains the sphere, but the radial far test rejects it.
    let wide = WorldView::new(orthographic(camera, [-100.0, 100.0], [0.0, 8.0]));
    assert!(!wide.visible(&Sphere {
        centre: [38.0, 0.0, 4.0],
        radius: 1.0
    }));
}

#[test]
fn t_wrn_01_level_and_refinement_for_full_9_by_9_windows() {
    // Tens digit = level. Low hex digit flags -X, +X, -Z, +Z from least to most significant.
    let radius_two = "
        3a 20 20 20 20 20 20 20 39
        20 20 20 28 28 28 20 20 20
        20 20 2a 10 10 10 29 20 20
        20 22 10 10 10 10 10 21 20
        20 22 10 10 10 10 10 21 20
        20 22 10 10 10 10 10 21 20
        20 20 26 10 10 10 25 20 20
        20 20 20 24 24 24 20 20 20
        36 20 20 20 20 20 20 20 35";
    let radius_three = "
        20 20 20 28 28 28 20 20 20
        20 20 2a 10 10 10 29 20 20
        20 2a 10 10 10 10 10 29 20
        22 10 10 10 10 10 10 10 21
        22 10 10 10 10 10 10 10 21
        22 10 10 10 10 10 10 10 21
        20 26 10 10 10 10 10 25 20
        20 20 26 10 10 10 25 20 20
        20 20 20 24 24 24 20 20 20";
    let mut asset = terrain(97);
    asset.header.origin = [-16.0, 24.0];
    for (x, z, far, centre, table) in [
        (17.0, 57.0, 200.0, [4, 4], radius_two),
        (39.0, 79.0, 512.0, [6, 6], radius_three),
    ] {
        let view = WorldView::new(down_camera(x, z, 4.0, far));
        let settings = TerrainRenderSettings {
            window: 4,
            lightmap_radius: Some(1),
            ..Default::default()
        };
        let patches = PatchWindow::new(&asset, view, settings);
        assert_eq!(patches.centre(), centre);
        let actual: Vec<_> = patches
            .patches()
            .map(|p| {
                let flags = [p.edges.minus_x, p.edges.plus_x, p.edges.minus_z, p.edges.plus_z]
                    .into_iter()
                    .enumerate()
                    .map(|(i, bit)| u8::from(bit) << i)
                    .sum::<u8>();
                let [x, z] = centre;
                assert_eq!(
                    p.light_map,
                    i64::from(p.patch.x).abs_diff(x) <= 1 && i64::from(p.patch.z).abs_diff(z) <= 1
                );
                ((p.level as u8 + 1) << 4) | flags
            })
            .collect();
        let expected: Vec<_> = table
            .split_whitespace()
            .map(|code| u8::from_str_radix(code, 16).unwrap())
            .collect();
        assert_eq!(actual, expected);
        let full = PatchWindow::new(
            &asset,
            view,
            TerrainRenderSettings {
                detail: TerrainDetail::Full,
                ..settings
            },
        );
        assert_eq!(full.patches().count(), 81);
        assert!(
            full.patches()
                .all(|detail| detail.level == DetailLevel::One && detail.edges == Default::default())
        );
    }
}

#[test]
fn t_wrn_01_centre_patch_on_and_around_mirrored_patch_lines() {
    let mut asset = terrain(97);
    asset.header.origin = [-16.0, -64.0];
    asset.header.cell_size = 2.0;
    for (x, z, expected) in [
        (47.75, -0.25, [3, 3]),
        (48.0, 0.0, [4, 3]),
        (48.25, 0.25, [4, 4]),
        (-16.0, -64.0, [0, -1]),
        (176.0, 128.0, [12, 11]),
        (-16.25, 0.0, [0, 3]),
        (-32.0, 0.0, [-1, 3]),
        (176.25, 0.0, [12, 3]),
        (48.0, -64.25, [4, -1]),
        (48.0, -80.0, [4, -2]),
        (48.0, 128.25, [4, 11]),
        (48.0, 144.0, [4, 12]),
    ] {
        let view = WorldView::new(down_camera(x, z, 4.0, 200.0));
        assert_eq!(
            PatchWindow::new(&asset, view, Default::default()).centre(),
            expected,
            "camera at ({x}, {z})"
        );
    }
}

#[test]
fn t_wrn_02_no_clear_pixels_at_lod_seams_from_100_viewpoints() {
    common::gpu_test("t_wrn_02", || {
        let size = PixelSize::new(96, 96);
        let mut frames = GpuFrames::new(size);
        let mut cache = cache(&frames.gpu, &[]);
        let mut asset = terrain(105);
        let mut seed = 0x8974_49d5u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            f32::from((seed >> 16) as u16) / 65535.0
        };
        for h in &mut asset.heights {
            *h = random() * 20.0 - 10.0;
        }
        let mut draw = drawable(asset, &mut cache);
        let mut captured_levels = [false; 3];
        for n in 0..100 {
            let eye = Vec3::new(
                47.0 + 10.0 * random(),
                61.0 + 27.0 * random(),
                47.0 + 10.0 * random(),
            );
            let target = Vec3::new(
                eye.x + 9.0 * (random() - 0.5),
                0.0,
                eye.z + 9.0 * (random() - 0.5),
            );
            let heading = n as f32 * 0.618;
            let up = Vec3::new(heading.cos(), 0.0, heading.sin());
            let camera = Camera::perspective(eye, target, up, 1.23, 1.0, 0.1, 180.0).unwrap();
            let style = TerrainRenderSettings {
                window: 6,
                ..Default::default()
            };
            draw.prepare(&frames.gpu, WorldView::new(camera), style).unwrap();
            for patch in draw.visible_patches() {
                captured_levels[patch.level as usize] = true;
            }
            let result = frames.draw(
                Scene {
                    ambient: [2.0; 3],
                    ..scene(camera)
                },
                Vec4::ZERO,
                |frame| {
                    draw.submit(frame, &[]).unwrap();
                },
            );
            // Opaque white against zero forms a coverage mask. Every ray that remains
            // inside the patch window across the terrain's full height range must hit.
            let inverse = (camera.projection * camera.view).inverse();
            let [cx, cz] = PatchWindow::new(draw.terrain().asset(), WorldView::new(camera), style).centre();
            let x_range = ((cx - 6).max(0) * 8) as f32 + 0.01..((cx + 7).min(13) * 8) as f32 - 0.01;
            let z_range = ((cz - 6).max(0) * 8) as f32 + 0.01..((cz + 7).min(13) * 8) as f32 - 0.01;
            let mut checked = 0;
            for y in 0..size.height {
                for x in 0..size.width {
                    let far = inverse.project_point3(Vec3::new(
                        (x as f32 + 0.5) * 2.0 / size.width as f32 - 1.0,
                        1.0 - (y as f32 + 0.5) * 2.0 / size.height as f32,
                        1.0,
                    ));
                    let ray = far - eye;
                    let covers = [-10.0, 10.0].into_iter().all(|h| {
                        let p = eye + ray * ((h - eye.y) / ray.y);
                        x_range.contains(&p.x) && z_range.contains(&p.z)
                    });
                    if covers {
                        checked += 1;
                        let i = ((y * size.width + x) * 4) as usize;
                        assert!(
                            result.rgba[i] > 240,
                            "uncovered pixel at ({x}, {y}) in viewpoint {n}"
                        );
                    }
                }
            }
            assert!(checked > 4_000, "only {checked} pixels checked in viewpoint {n}");
        }
        assert_eq!(captured_levels, [true; 3]);
    });
}

#[test]
fn t_wrn_03_cells_blends_colour_map_insets_and_light_maps_match_cpu_reference() {
    common::gpu_test("t_wrn_03_full_detail", || {
        let size = PixelSize::new(256, 128);
        let mut frames = GpuFrames::new(size);
        let map = image(8, 8, |x, y| [32 + 28 * x as u8, 35 + 25 * y as u8, 140, 255]);
        let layer_a = image(4, 4, |x, y| [220 + x as u8 * 6, 82 + y as u8 * 20, 106, 255]);
        let layer_b = image(4, 4, |x, y| {
            [202, 150 + x as u8 * 20, 80 + y as u8 * 12, 48 + x as u8 * 42]
        });
        let light_map = image(128, 128, |x, y| {
            let alpha = if x % 4 == 0 || y % 4 == 3 {
                0
            } else {
                30 + (x % 7 + y % 5) as u8 * 16
            };
            if x < 16 {
                [0, 0, 0, alpha]
            } else {
                [240, 150 + (y % 8) as u8 * 8, 205 - (x % 8) as u8 * 20, alpha]
            }
        });
        let mut cache = cache(
            &frames.gpu,
            &[
                ("map.ktx2", rgba_ktx2(&map)),
                ("first.ktx2", rgba_ktx2(&layer_a)),
                ("second.ktx2", rgba_ktx2(&layer_b)),
                ("light-map.ktx2", rgba_ktx2(&light_map)),
            ],
        );
        let mut asset = terrain(33);
        let normal_y = [8192, 24576];
        // The dimmer samples are the endpoints of both TER-003 diagonals.
        asset.normals = Some(
            (0..33)
                .flat_map(|j| (0..33).map(move |i| [0, normal_y[(i + j) % 2], 0]))
                .collect(),
        );
        asset.tiles = Some(vec!["first.ktx2".into(), String::new(), "second.ktx2".into()]);
        let mut records = vec![String::new(); 16];
        records[0] = "map.ktx2".into();
        asset.colour_map = Some(ColourMap {
            patches_per_record: 1,
            records_per_side: 4,
            records,
        });
        asset.light_map = Some(LightMap {
            texture: "light-map.ktx2".into(),
            texels_per_cell: 4,
            used_texels: 2,
            darkness: 0.72,
        });
        for row in asset.cells.as_chunks_mut::<32>().0 {
            for (i, cell) in row.iter_mut().enumerate() {
                match i % 8 {
                    1 => {
                        cell.colour_map_cell = true;
                        cell.tiles[0] = 0;
                    }
                    2 => cell.tiles[0] = 99,
                    3 => cell.tiles[0] = 0,
                    4 | 5 => {
                        cell.tiles = [0, 2];
                        cell.orientations[1] = 1;
                    }
                    6 => cell.tiles = [0, 1],
                    7 => cell.tiles = [1, 2],
                    _ => {}
                }
            }
        }
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 100.0), [0.0, 16.0], [0.0, 8.0]);
        let fog_rgb = [0.12, 0.25, 0.38];
        let scene = Scene {
            fog: Some(Fog {
                mode: FogMode::Linear {
                    start: 0.0,
                    end: 25.0,
                },
                measure: FogMeasure::Depth,
                colour: fog_rgb,
            }),
            ..scene(camera)
        };
        let terrain_material = {
            let mut material = Material::default();
            material.ambient = [0.5, 0.5, 0.5, 1.0];
            material
        };
        for (blend, double, normalize, name) in [
            (LayerBlend::Add, false, false, "t_wrn_03_add"),
            (LayerBlend::Over, true, false, "t_wrn_03_over"),
            (LayerBlend::Over, true, true, "t_wrn_03_normalized"),
        ] {
            let mut scene = scene;
            scene.lighting.normalize_normals = normalize;
            let [dim, bright] = normal_y.map(|y| {
                cpu::vertex(
                    Vertex {
                        normal: [0.0, f32::from(y) / 32767.0, 0.0],
                        ..Vertex::default()
                    },
                    Mat4::IDENTITY,
                    &cpu::authored_material(terrain_material.clone(), PIPELINE),
                    cpu::authored_scene(scene, PIPELINE),
                    &[cpu::authored_light(LIGHT, PIPELINE)],
                )
            });
            asset.header.layer_blend = blend;
            asset.header.colour_map_double_inset = double;
            let mut draw = drawable(asset.clone(), &mut cache);
            cache.finish_pending(Duration::from_secs(15)).unwrap();
            draw.prepare(
                &frames.gpu,
                WorldView::new(camera),
                TerrainRenderSettings {
                    lightmap_radius: Some(0),
                    ..TerrainRenderSettings::default()
                },
            )
            .unwrap();
            let actual = frames.draw(scene, CLEAR, |frame| draw.submit(frame, &[LIGHT]).unwrap());
            let expected = image(size.width, size.height, |x, y| {
                let xy = (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / 16.0;
                let cell = xy.floor();
                let local = xy - cell;
                let case = cell.x as u32 % 8;
                let inset = |v| (6.0 * v + 1.0) / 8.0;
                let texel = match case {
                    0..=2 | 7 if xy.x < 8.0 => {
                        let mut left = inset(cell.x / 8.0);
                        let mut right = inset((cell.x + 1.0) / 8.0);
                        let mut near = inset(cell.y / 8.0);
                        let far = inset((cell.y + 1.0) / 8.0);
                        if double {
                            right = inset(left + 1.0 / 8.0);
                            near = inset(far - 1.0 / 8.0);
                        }
                        left += (right - left) * local.x;
                        sample(
                            &map,
                            Vec2::new(left, near + (far - near) * local.y),
                            Address::Mirror,
                            true,
                        )
                    }
                    1 | 3 | 6 => sample(&layer_a, local, Address::Mirror, true),
                    4 | 5 => {
                        let a = sample(&layer_a, local, Address::Mirror, true);
                        let b = sample(&layer_b, Vec2::new(1.0 - local.y, local.x), Address::Mirror, true);
                        let rgb = match blend {
                            LayerBlend::Add => (a + b).min(Vec4::ONE).truncate(),
                            LayerBlend::Over => a.lerp(b, b.w).truncate(),
                        };
                        rgb.extend(a.w)
                    }
                    _ => Vec4::ONE,
                };
                // The off-diagonal corners contribute this barycentric weight.
                let bright_weight = if ((cell.x + cell.y) as u32).is_multiple_of(2) {
                    (local.x - local.y).abs()
                } else {
                    (1.0 - local.x - local.y).abs()
                };
                let light = dim.colour.lerp(bright.colour, bright_weight);
                let surface = Vec3::from_array(cpu::authored_rgb(fog_rgb, PIPELINE))
                    .lerp((texel * light).truncate(), dim.fog)
                    .extend(texel.w);
                let shaded = if xy.x < 8.0 {
                    let uv = (4.0 * cell + Vec2::ONE + 2.0 * local) / 128.0;
                    let baked = sample(&light_map, uv, Address::Mirror, true);
                    let colour = Vec3::from_array(cpu::authored_rgb(fog_rgb, PIPELINE))
                        .lerp((baked * light).truncate(), dim.fog);
                    cpu::blend(colour.extend(baked.w * 0.72), surface, ALPHA_BLEND)
                } else {
                    surface
                };
                cpu::display_pixel(shaded, PIPELINE)
            });
            check(name, &expected, &actual);
        }
    });
}

#[test]
fn t_wrn_03_missing_terrain_layers_leave_remaining_inputs() {
    common::gpu_test("t_wrn_03_missing_terrain_layers", || {
        let size = PixelSize::new(128, 128);
        let mut frames = GpuFrames::new(size);
        let texels = image(1, 1, |_, _| [122, 183, 228, 115]);
        let mut cache = cache(&frames.gpu, &[("tile.ktx2", rgba_ktx2(&texels))]);
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 100.0), [0.0, 8.0], [0.0, 8.0]);
        let scene = scene(camera);
        let mut material = Material::default();
        material.ambient = [0.5, 0.5, 0.5, 1.0];
        let lit = cpu::vertex(
            Vertex {
                normal: [0.0, 1.0, 0.0],
                ..Vertex::default()
            },
            Mat4::IDENTITY,
            &cpu::authored_material(material, PIPELINE),
            cpu::authored_scene(scene, PIPELINE),
            &[cpu::authored_light(LIGHT, PIPELINE)],
        )
        .colour;
        let tile = sample(&texels, Vec2::ZERO, Address::Mirror, true);
        for blend in [LayerBlend::Add, LayerBlend::Over] {
            let mut asset = terrain(33);
            asset.header.layer_blend = blend;
            asset.tiles = Some(vec!["tile.ktx2".into(), "missing.ktx2".into()]);
            for (i, cell) in asset.cells.iter_mut().enumerate() {
                cell.tiles = [[0, 1], [1, 0], [1, 1], [NO_TILE; 2]][i % 4];
            }
            let mut draw = drawable(asset, &mut cache);
            cache.finish_pending(Duration::from_secs(15)).unwrap();
            draw.prepare(
                &frames.gpu,
                WorldView::new(camera),
                TerrainRenderSettings::default(),
            )
            .unwrap();
            let actual = frames.draw(scene, CLEAR, |frame| draw.submit(frame, &[LIGHT]).unwrap());
            let expected = image(size.width, size.height, |x, _| {
                let texel = match x / 16 % 4 {
                    0 => tile,
                    1 => tile.truncate().extend(1.0),
                    _ => Vec4::ONE,
                };
                cpu::display_pixel(texel * lit, PIPELINE)
            });
            check(&format!("t_wrn_03_missing_{blend:?}"), &expected, &actual);
        }
    });
}

#[test]
fn t_wrn_03_light_map_samples_four_stored_packed_mips_with_bias() {
    common::gpu_test("t_wrn_03_light_map_mips", || {
        let size = PixelSize::new(16, 16);
        let mut frames = GpuFrames::new(size);
        let colours = [[15u8, 2, 0, 12], [0, 12, 4, 9], [5, 1, 15, 15], [10, 14, 3, 6]];
        let packed = std::array::from_fn::<_, 4, _>(|mip| {
            let [r, g, b, a] = colours[mip].map(u16::from);
            let word = (a << 12) | (r << 8) | (g << 4) | b;
            word.to_le_bytes().repeat((256 >> mip) * (256 >> mip))
        });
        let mips = std::array::from_fn::<_, 4, _>(|mip| {
            image(256 >> mip, 256 >> mip, |_, _| {
                colours[mip].map(|value| value * 17)
            })
        });
        let mut cache = cache(
            &frames.gpu,
            &[(
                "baked.ktx2",
                ktx2(
                    PixelFormat::Packed16(Packed16::A4R4G4B4),
                    256,
                    256,
                    &packed.each_ref().map(Vec::as_slice),
                ),
            )],
        );
        let mut asset = terrain(33);
        asset.light_map = Some(LightMap {
            texture: "baked.ktx2".into(),
            texels_per_cell: 8,
            used_texels: 6,
            darkness: 1.0,
        });
        let mut draw = drawable(asset, &mut cache);
        cache.finish_pending(Duration::from_secs(15)).unwrap();

        let ambient = Vec3::from_array(cpu::authored_rgb(AMBIENT, PIPELINE));
        let reflectance = Vec3::from_array(cpu::authored_rgb([0.5; 3], PIPELINE));
        let lit = ambient * reflectance + Vec3::from_array(cpu::authored_rgb(DIFFUSE, PIPELINE));
        for cells in [8.0f32, 32.0] {
            let camera = orthographic(
                down_camera(cells * 0.5, cells * 0.5, 40.0, 100.0),
                [0.0, cells],
                [0.0, cells],
            );
            draw.prepare(
                &frames.gpu,
                WorldView::new(camera),
                TerrainRenderSettings {
                    detail: TerrainDetail::Full,
                    ..Default::default()
                },
            )
            .unwrap();
            let actual = frames.draw(scene(camera), CLEAR, |frame| {
                draw.submit(frame, &[LIGHT]).unwrap()
            });
            let baked = cpu::Texture {
                mips: &mips,
                srgb: true,
            }
            .sample(
                Vec2::ZERO,
                (6.0 * cells / size.width as f32).log2(),
                Sampling {
                    address: Address::Mirror,
                    filter: Filter::Linear,
                    mip_filter: MipFilter::Linear,
                    lod_bias: -1.0,
                },
                PIPELINE,
            )
            .unwrap();
            let shaded = cpu::blend(
                (baked.truncate() * lit).extend(baked.w),
                lit.extend(1.0),
                ALPHA_BLEND,
            );
            let expected = image(size.width, size.height, |_, _| {
                cpu::display_pixel(shaded, PIPELINE)
            });
            check(&format!("t_wrn_03_light_map_{cells}_cells"), &expected, &actual);
        }
    });
}

#[test]
fn t_wrn_03_coarse_fans_keep_colour_map_and_tile_fallback() {
    common::gpu_test("t_wrn_03_coarse", || {
        let size = PixelSize::new(192, 96);
        let mut frames = GpuFrames::new(size);
        let map = image(8, 8, |x, y| [28 + 28 * x as u8, 217 - 23 * y as u8, 70, 255]);
        let tile = image(2, 2, |x, y| [32 + 180 * x as u8, 46, 48 + 170 * y as u8, 255]);
        let mut cache = cache(
            &frames.gpu,
            &[("map.ktx2", rgba_ktx2(&map)), ("tile.ktx2", rgba_ktx2(&tile))],
        );
        let mut asset = terrain(97);
        let mut records = vec![String::new(); 144];
        records[5] = "map.ktx2".into();
        asset.colour_map = Some(ColourMap {
            patches_per_record: 1,
            records_per_side: 12,
            records,
        });
        asset.tiles = Some(vec!["tile.ktx2".into()]);
        for row in asset.cells.as_chunks_mut::<96>().0 {
            for cell in row[48..56].iter_mut().step_by(2) {
                cell.tiles[0] = 0;
                cell.orientations[0] = 2;
            }
        }
        let mut draw = drawable(asset, &mut cache);
        cache.finish_pending(Duration::from_secs(15)).unwrap();
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 200.0), [40.0, 56.0], [0.0, 8.0]);
        draw.prepare(
            &frames.gpu,
            WorldView::new(camera),
            TerrainRenderSettings::default(),
        )
        .unwrap();
        for (x, level) in [(5, DetailLevel::Two), (6, DetailLevel::Three)] {
            assert!(
                draw.visible_patches()
                    .iter()
                    .any(|detail| detail.patch.x == x && detail.patch.z == 0 && detail.level == level)
            );
        }
        let actual = frames.draw(
            Scene {
                ambient: [2.0; 3],
                ..scene(camera)
            },
            CLEAR,
            |frame| {
                draw.submit(frame, &[]).unwrap();
            },
        );
        let expected = image(size.width, size.height, |x, y| {
            let p = (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / 12.0;
            let texel = if p.x < 8.0 {
                sample(&map, (Vec2::ONE + p * 0.75) / 8.0, Address::Mirror, true)
            } else if (p.x as u32).is_multiple_of(2) {
                sample(&tile, Vec2::ONE - p.fract(), Address::Mirror, true)
            } else {
                Vec4::ONE
            };
            cpu::display_pixel(texel, PIPELINE)
        });
        check("t_wrn_03_coarse", &expected, &actual);
    });
}

#[test]
fn t_ter_03_eight_tile_orientations_match_reference_images() {
    common::gpu_test("t_ter_03", || {
        let size = PixelSize::new(24, 24);
        let mut frames = GpuFrames::new(size);
        let tile = image(4, 4, |x, y| {
            if x == 0 && y == 0 {
                [255, 20, 55, 255]
            } else {
                [30 + 25 * x as u8, 45 + 35 * y as u8, 166, 255]
            }
        });
        let mut cache = cache(&frames.gpu, &[("tile.ktx2", rgba_ktx2(&tile))]);
        let mut asset = terrain(33);
        asset.tiles = Some(vec!["tile.ktx2".into()]);
        for (orientation, cell) in asset.cells.iter_mut().take(8).enumerate() {
            cell.tiles[0] = 0;
            cell.orientations[0] = orientation as u8;
        }
        let mut draw = drawable(asset, &mut cache);
        cache.finish_pending(Duration::from_secs(15)).unwrap();
        for orientation in 0..8 {
            let x = orientation as f32;
            let camera = orthographic(down_camera(x + 0.5, 0.5, 10.0, 80.0), [x, x + 1.0], [0.0, 1.0]);
            draw.prepare(
                &frames.gpu,
                WorldView::new(camera),
                TerrainRenderSettings::default(),
            )
            .unwrap();
            let actual = frames.draw(
                Scene {
                    ambient: [2.0; 3],
                    ..scene(camera)
                },
                CLEAR,
                |frame| {
                    draw.submit(frame, &[]).unwrap();
                },
            );
            let mut reference = image(4, 4, |i, j| {
                let [u, v] = match orientation {
                    0 => [i, j],
                    1 => [3 - j, i],
                    2 => [3 - i, 3 - j],
                    3 => [j, 3 - i],
                    4 => [3 - i, j],
                    5 => [j, i],
                    6 => [i, 3 - j],
                    _ => [3 - j, 3 - i],
                };
                let byte = ((v * 4 + u) * 4) as usize;
                tile.rgba[byte..byte + 4].try_into().unwrap()
            });
            // Turn each oriented 4 × 4 reference into its bilinear display image.
            reference = image(size.width, size.height, |x, y| {
                let uv = (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / 24.0;
                cpu::display_pixel(sample(&reference, uv, Address::Mirror, true), PIPELINE)
            });
            check(
                &format!("t_ter_03_orientation_{orientation}"),
                &reference,
                &actual,
            );
        }
    });
}

fn water_body(kind: WaterKind, surface: &str, caustics: &str, height: f32, opacity: u8) -> WaterBody {
    let mut vertices = Vec::new();
    for z in 0..3 {
        for x in 0..3 {
            vertices.push(WaterVertex {
                position: [8.0 - 4.0 * x as f32, height, 4.0 * z as f32],
                colour: u32::from_be_bytes([opacity, 192, 224, 160]),
                uv: [1.0 - x as f32 * 0.5, z as f32 * 0.5],
                bob_offset: 0.0,
                bob_dir: i8::from(kind == WaterKind::River),
            });
        }
    }
    WaterBody {
        kind,
        columns: 3,
        rows: 3,
        texture: surface.into(),
        caustics: caustics.into(),
        bounds: Sphere {
            centre: [4.0, height, 4.0],
            radius: 6.0,
        },
        ceiling: height + 2.0,
        ripple_limit: 1.0,
        vertices,
    }
}

fn water_reference(surface: Vec4, caustic: Vec4, opacity: u8, destination: Vec4) -> Vec4 {
    let rgb = cpu::decode_texel([192, 224, 160, 255], true, PIPELINE).truncate();
    let ambient = Vec3::from_array(cpu::authored_rgb(AMBIENT, PIPELINE));
    let reflectance = Vec3::from_array(cpu::authored_rgb([0.5; 3], PIPELINE));
    let light = ambient * reflectance + Vec3::from_array(cpu::authored_rgb(DIFFUSE, PIPELINE)) * rgb;
    let src =
        (surface.truncate() * caustic.truncate() * light).extend(surface.w * f32::from(opacity) / 255.0);
    cpu::blend(src, destination, ALPHA_BLEND)
}

#[test]
fn wrn_040_folded_water_grids_cull_back_faces_for_rivers_and_ponds() {
    common::gpu_test("wrn_040_folded_water", || {
        let size = PixelSize::new(64, 64);
        let mut frames = GpuFrames::new(size);
        let surface = [220, 145, 95, 190];
        let mut cache = cache(
            &frames.gpu,
            &[
                ("water.ktx2", rgba_ktx2(&image(1, 1, |_, _| surface))),
                ("white.ktx2", rgba_ktx2(&image(1, 1, |_, _| [255; 4]))),
                (
                    "white.cstexseq",
                    b"frames = [\"white.ktx2\"]\nframe_rate = 1\nloop_mode = \"loop\"\n".to_vec(),
                ),
            ],
        );
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 80.0), [0.0, 8.0], [0.0, 8.0]);
        let view = WorldView::new(camera);
        let visible = water_reference(
            cpu::decode_texel(surface, true, PIPELINE),
            Vec4::ONE,
            173,
            clear_pixel(),
        );
        let expected = image(size.width, size.height, |_, y| {
            cpu::display_pixel(if y < 48 { visible } else { clear_pixel() }, PIPELINE)
        });
        for (kind, caustics) in [(WaterKind::River, "white.cstexseq"), (WaterKind::Pond, "")] {
            let mut body = water_body(kind, "water.ktx2", caustics, 0.0, 173);
            // The last row folds back over the front-facing strip and sits closer to the camera.
            for (row, [height, z]) in
                body.vertices
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .zip([[0.0, 0.0], [0.0, 6.0], [1.0, 2.0]])
            {
                for vertex in row {
                    vertex.position[1] = height;
                    vertex.position[2] = z;
                }
            }
            let mut draw = WaterDraw::new(
                &frames.gpu,
                &mut cache,
                vec![body],
                WaterSettings {
                    pond_warmup: 0,
                    ..Default::default()
                },
                view,
            )
            .unwrap();
            cache.finish_pending(Duration::from_secs(15)).unwrap();
            draw.prepare(&frames.gpu, view, 0.0, MissingCaustics::Skip)
                .unwrap();
            let actual = frames.draw(scene(camera), CLEAR, |frame| {
                draw.submit(frame, &[LIGHT]).unwrap()
            });
            check(&format!("wrn_040_folded_{kind:?}"), &expected, &actual);
        }
    });
}

#[test]
fn wrn_040_041_043_rivers_animate_and_use_independent_surface_alpha() {
    common::gpu_test("wrn_rivers", || {
        let size = PixelSize::new(64, 64);
        let mut frames = GpuFrames::new(size);
        let surface = image(4, 4, |x, y| [100 + 20 * x as u8, 132 + 23 * y as u8, 214, 139]);
        let caustic_a = image(2, 2, |x, y| [211, 100 + 60 * x as u8, 41 + 81 * y as u8, 0]);
        let caustic_b = image(2, 2, |x, y| [195 - 60 * y as u8, 232, 138 + 60 * x as u8, 50]);
        let mut cache = cache(
            &frames.gpu,
            &[
                ("river.ktx2", rgba_ktx2(&surface)),
                ("a.ktx2", rgba_ktx2(&caustic_a)),
                ("b.ktx2", rgba_ktx2(&caustic_b)),
                (
                    "river.cstexseq",
                    b"frames = [\"a.ktx2\", \"b.ktx2\"]\nframe_rate = 2\nloop_mode = \"loop\"\n".to_vec(),
                ),
            ],
        );
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 80.0), [0.0, 8.0], [0.0, 8.0]);
        let view = WorldView::new(camera);
        let mut draw = WaterDraw::new(
            &frames.gpu,
            &mut cache,
            vec![water_body(
                WaterKind::River,
                "river.ktx2",
                "river.cstexseq",
                0.0,
                173,
            )],
            WaterSettings {
                river_scroll: 0.25,
                pond_warmup: 0,
                ..Default::default()
            },
            view,
        )
        .unwrap();
        cache.finish_pending(Duration::from_secs(15)).unwrap();
        let invisible = WorldView::new(down_camera(600.0, 4.0, 10.0, 80.0));
        for (n, elapsed, view, shift, caustic, height) in [
            (0, 0.0, view, 0.0, Some(&caustic_a), 0.0),
            (1, 0.5, view, 0.125, Some(&caustic_b), 0.001),
            (2, 0.5, invisible, 0.125, None, 0.001),
            (3, 0.0, view, 0.125, Some(&caustic_a), 0.001),
        ] {
            draw.prepare(&frames.gpu, view, elapsed, MissingCaustics::Skip)
                .unwrap();
            let vertex = draw.water().bodies().next().unwrap().vertices[0];
            assert!((vertex.position[1] - height).abs() < 1.0e-6);
            assert!((vertex.uv[1] - shift).abs() < 1.0e-6);
            let actual = frames.draw(scene(camera), CLEAR, |frame| {
                draw.submit(frame, &[LIGHT]).unwrap()
            });
            let expected = image(size.width, size.height, |x, y| {
                let mut pixel = clear_pixel();
                if let Some(caustic) = caustic {
                    let uv =
                        (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / 64.0 + Vec2::new(0.0, shift);
                    pixel = water_reference(
                        sample(&surface, uv, Address::Wrap, true),
                        sample(caustic, uv, Address::Wrap, true),
                        173,
                        pixel,
                    );
                }
                cpu::display_pixel(pixel, PIPELINE)
            });
            check(&format!("wrn_river_frame_{n}"), &expected, &actual);
        }
        let mut missing = WaterDraw::new(
            &frames.gpu,
            &mut cache,
            vec![water_body(
                WaterKind::River,
                "river.ktx2",
                "absent.cstexseq",
                0.0,
                173,
            )],
            WaterSettings {
                pond_warmup: 0,
                ..Default::default()
            },
            view,
        )
        .unwrap();
        cache.finish_pending(Duration::from_secs(15)).unwrap();
        for (policy, name) in [
            (MissingCaustics::Skip, "wrn_river_skip"),
            (MissingCaustics::SurfaceOnly, "wrn_river_surface"),
        ] {
            missing.prepare(&frames.gpu, view, 0.0, policy).unwrap();
            let actual = frames.draw(scene(camera), CLEAR, |frame| {
                missing.submit(frame, &[LIGHT]).unwrap()
            });
            let expected = image(size.width, size.height, |x, y| {
                let uv = (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / 64.0;
                let pixel = if policy == MissingCaustics::SurfaceOnly {
                    water_reference(
                        sample(&surface, uv, Address::Wrap, true),
                        Vec4::ONE,
                        173,
                        clear_pixel(),
                    )
                } else {
                    clear_pixel()
                };
                cpu::display_pixel(pixel, PIPELINE)
            });
            check(name, &expected, &actual);
        }
    });
}

#[test]
fn wrn_041_042_rivers_and_ponds_use_linear_fog_and_keep_surface_alpha() {
    common::gpu_test("wrn_041_042_fog", || {
        let size = PixelSize::new(64, 64);
        let mut frames = GpuFrames::new(size);
        let surface = [220, 145, 95, 190];
        let caustic = [164, 213, 181, 0];
        let mut cache = cache(
            &frames.gpu,
            &[
                ("water.ktx2", rgba_ktx2(&image(1, 1, |_, _| surface))),
                ("caustic.ktx2", rgba_ktx2(&image(1, 1, |_, _| caustic))),
                (
                    "water.cstexseq",
                    br#"frames = ["caustic.ktx2"]
frame_rate = 2
loop_mode = "loop"
"#
                    .to_vec(),
                ),
            ],
        );
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 100.0), [0.0, 8.0], [0.0, 8.0]);
        let view = WorldView::new(camera);
        let fog = Fog {
            mode: FogMode::Linear {
                start: 0.0,
                end: 20.0,
            },
            measure: FogMeasure::Depth,
            colour: [0.2, 0.6, 0.8],
        };
        let fogged_scene = Scene {
            fog: Some(fog),
            ..scene(camera)
        };
        let caustic = cpu::decode_texel(caustic, true, PIPELINE);
        for (kind, sequence, caustic) in [
            (WaterKind::River, "water.cstexseq", caustic),
            (WaterKind::Pond, "", Vec4::ONE),
        ] {
            let mut draw = WaterDraw::new(
                &frames.gpu,
                &mut cache,
                vec![water_body(kind, "water.ktx2", sequence, 0.0, 173)],
                WaterSettings {
                    pond_warmup: 0,
                    ..Default::default()
                },
                view,
            )
            .unwrap();
            cache.finish_pending(Duration::from_secs(15)).unwrap();
            draw.prepare(&frames.gpu, view, 0.0, MissingCaustics::Skip)
                .unwrap();
            let actual = frames.draw(fogged_scene, CLEAR, |frame| draw.submit(frame, &[LIGHT]).unwrap());
            let alpha = f32::from(surface[3]) * 173.0 / (255.0 * 255.0);
            let unfogged = water_reference(
                cpu::decode_texel(surface, true, PIPELINE),
                caustic,
                173,
                clear_pixel(),
            );
            let tint = Vec3::from_array(cpu::authored_rgb(fog.colour, PIPELINE));
            let rgb =
                unfogged.truncate() * 0.5 + (tint * alpha + clear_pixel().truncate() * (1.0 - alpha)) * 0.5;
            let expected = cpu::display_pixel(rgb.extend(unfogged.w), PIPELINE);
            let i = (32 * 64 + 32) * 4;
            assert!(
                actual.rgba[i..i + 4]
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "{kind:?}: got {:?}, expected {expected:?}",
                &actual.rgba[i..i + 4]
            );
        }
    });
}

#[test]
fn wrn_042_ponds_show_ripples_and_sort_by_bounds_distance() {
    common::gpu_test("wrn_ponds", || {
        let size = PixelSize::new(64, 64);
        let mut frames = GpuFrames::new(size);
        let near = [226, 82, 41, 138];
        let far = [70, 157, 236, 193];
        let mut cache = cache(
            &frames.gpu,
            &[
                ("near.ktx2", rgba_ktx2(&image(1, 1, |_, _| near))),
                ("far.ktx2", rgba_ktx2(&image(1, 1, |_, _| far))),
            ],
        );
        let camera = orthographic(down_camera(4.0, 4.0, 10.0, 80.0), [0.0, 8.0], [0.0, 8.0]);
        let view = WorldView::new(camera);
        // File order is near then far. The near pond is also physically behind
        // the far pond, so sorting by the mesh or a representative vertex fails.
        let mut a = water_body(WaterKind::Pond, "near.ktx2", "", 0.0, 181);
        a.bounds.centre[1] = 3.0;
        a.vertices[4].position[1] = 0.5;
        let mut b = water_body(WaterKind::Pond, "far.ktx2", "", 1.0, 216);
        b.bounds.centre[1] = -2.0;
        let mut draw = WaterDraw::new(
            &frames.gpu,
            &mut cache,
            vec![a, b],
            WaterSettings {
                pond_warmup: 0,
                pond_rate: 2.0,
                ..Default::default()
            },
            view,
        )
        .unwrap();
        cache.finish_pending(Duration::from_secs(15)).unwrap();
        draw.prepare(&frames.gpu, view, 0.5, MissingCaustics::Skip)
            .unwrap();
        let height = draw.water().bodies().next().unwrap().vertices[4].position[1];
        assert!(height < 0.5);
        let actual = frames.draw(scene(camera), CLEAR, |frame| {
            draw.submit(frame, &[LIGHT]).unwrap()
        });
        let far = water_reference(
            cpu::decode_texel(far, true, PIPELINE),
            Vec4::ONE,
            216,
            clear_pixel(),
        );
        let combined = water_reference(cpu::decode_texel(near, true, PIPELINE), Vec4::ONE, 181, far);
        check(
            "wrn_pond_sort",
            &image(size.width, size.height, |_, _| {
                cpu::display_pixel(combined, PIPELINE)
            }),
            &actual,
        );
    });
}
