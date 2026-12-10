//! Terrain detail, texturing and world visibility (WRN-001, WRN-010–030).

mod geometry;
mod gpu;

pub use cs_profile::engine::terrain_render::{TerrainDetail, TerrainRenderSettings};
pub use geometry::{DetailLevel, Patch, PatchDetail, PatchWindow, RefinedEdges};
pub use gpu::{TerrainDraw, TerrainDrawError};

use cs_formats::terrain::Sphere;
use cs_profile::Profile;
use cs_profile::engine::{render, zone};
use glam::{DVec3, DVec4};

use crate::shading::Camera;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewDistanceRange {
    pub min: f32,
    pub max: f32,
}

impl Default for ViewDistanceRange {
    fn default() -> Self {
        Self {
            min: 128.0,
            max: render::DEFAULT_FAR,
        }
    }
}

impl ViewDistanceRange {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            min: profile
                .float(zone::VIEW_DISTANCE_MIN)
                .map_or(defaults.min, |v| v as f32),
            max: profile.float(render::FAR).map_or(defaults.max, |v| v as f32),
        }
    }
}

/// WRN-001. Pass the current setting and visibility each frame to obtain the camera's far plane.
/// With no setting the profile maximum is selected. For inverted ranges the maximum wins.
pub fn view_distance(
    setting: Option<f32>,
    range: ViewDistanceRange,
    zone_view_factor: f32,
    visibility_factor: f32,
) -> f32 {
    let minimum = range.min.min(range.max);
    let selected = setting.unwrap_or(range.max).max(minimum).min(range.max);
    (selected * zone_view_factor.clamp(0.2, 3.0)).trunc() * visibility_factor
}

/// WRN-030 culling, shared by terrain and water. Planes point into the wgpu clip volume.
#[derive(Debug, Clone, Copy)]
pub struct WorldView {
    camera: Camera,
    planes: [Option<DVec4>; 6],
}

impl WorldView {
    pub fn new(camera: Camera) -> Self {
        let rows = (camera.projection.as_dmat4() * camera.view.as_dmat4()).transpose();
        let (x, y, z, w) = (rows.x_axis, rows.y_axis, rows.z_axis, rows.w_axis);
        let planes = [w + x, w - x, w + y, w - y, z, w - z].map(|plane| {
            let length = plane.truncate().length();
            (length > 0.0).then(|| plane / length)
        });
        Self { camera, planes }
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    fn same_visibility(self, other: Self) -> bool {
        self.camera.eye == other.camera.eye
            && self.camera.far == other.camera.far
            && self.planes == other.planes
    }

    pub fn visible(&self, sphere: &Sphere) -> bool {
        self.sphere_visible(
            DVec3::from_array(sphere.centre.map(f64::from)),
            f64::from(sphere.radius),
        )
    }

    fn sphere_visible(&self, centre: DVec3, radius: f64) -> bool {
        self.camera.eye.as_dvec3().distance(centre) <= f64::from(self.camera.far) + radius
            && self
                .planes
                .iter()
                .flatten()
                .all(|plane| plane.dot(centre.extend(1.0)) > -radius)
    }
}

pub(super) fn texture_view(handle: &crate::TextureHandle) -> Option<crate::material::MaterialTexture> {
    crate::material::MaterialTexture::from_handle(handle)
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;

    fn sphere(centre: [f32; 3], radius: f32) -> Sphere {
        Sphere { centre, radius }
    }

    // WRN-030: outside when farther than far + radius from the eye, or at least radius behind a plane.
    #[test]
    fn wrn_030_spheres_beyond_far_plus_radius_or_behind_a_plane_are_culled() {
        let camera = Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.23, 1.0, 0.1, 100.0).unwrap();
        let view = WorldView::new(camera);
        assert!(view.visible(&sphere([0.0, 0.0, -50.0], 1.0)));
        // Inside every plane, but √(60² + 90²) ≈ 108.2 from the eye.
        assert!(!view.visible(&sphere([60.0, 0.0, -90.0], 5.0)));
        assert!(view.visible(&sphere([60.0, 0.0, -90.0], 9.0)));
        // Behind the camera: 3.1 behind the near plane.
        assert!(!view.visible(&sphere([0.0, 0.0, 3.0], 2.0)));
        assert!(view.visible(&sphere([0.0, 0.0, 3.0], 4.0)));
        // Beside the view: past the left plane by more or less than the radius.
        assert!(!view.visible(&sphere([-60.0, 0.0, -10.0], 5.0)));
        assert!(view.visible(&sphere([-60.0, 0.0, -10.0], 50.0)));
    }

    #[cfg(feature = "gpu")]
    mod gpu {
        use std::time::Duration;

        use cs_formats::terrain::{Cell, ColourMap, Header, LayerBlend, LightMap, NO_TILE, Terrain};
        use cs_formats::texture::{
            ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
            WriteTexture, write,
        };
        use cs_platform::window::PixelSize;
        use glam::Vec3;

        use super::*;
        use crate::material::MaterialDefaults;
        use crate::passes::{ClassicRenderer, PassSettings};
        use crate::resources::AssetId;
        use crate::shading::Scene;
        use crate::{GpuDevice, OffscreenTarget, RenderOptions, TextureCache, TextureCacheConfig, wgpu};

        const SIDE: u32 = 41;

        fn solid_ktx2(rgba: [u8; 4]) -> Vec<u8> {
            let pixels = rgba.repeat(16);
            write(&WriteTexture {
                info: TextureInfo {
                    width: 4,
                    height: 4,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Srgb,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata::default(),
                },
                supercompression: Supercompression::None,
                levels: &[&pixels],
                global_data: &[],
            })
            .unwrap()
        }

        /// A 40×40-cell terrain (5×5 patches) of gentle hills with two tile layers, a colour map
        /// and a light map.
        fn asset(tile: &str) -> Terrain {
            let heights = (0..SIDE * SIDE)
                .map(|i| ((i % SIDE) as f32 * 0.4).sin() * 2.0 + ((i / SIDE) as f32 * 0.3).cos() * 1.5)
                .collect();
            let cells = (0..(SIDE - 1) * (SIDE - 1))
                .map(|i| Cell {
                    tiles: match i % 4 {
                        0 => [0, 1],
                        1 => [1, NO_TILE],
                        2 => [NO_TILE, NO_TILE],
                        _ => [0, NO_TILE],
                    },
                    orientations: [(i % 8) as u8, ((i + 3) % 8) as u8],
                    colour_map_cell: i % 3 == 0,
                })
                .collect();
            Terrain {
                header: Header {
                    samples_per_side: SIDE,
                    cell_size: 1.0,
                    origin: [0.0; 2],
                    layer_blend: LayerBlend::Over,
                    colour_map_double_inset: false,
                },
                heights,
                normals: None,
                cells,
                tiles: Some(vec![tile.into(), "terrain/rock.ktx2".into()]),
                colour_map: Some(ColourMap {
                    patches_per_record: 5,
                    records_per_side: 1,
                    records: vec!["terrain/map.ktx2".into()],
                }),
                light_map: Some(LightMap {
                    texture: "terrain/light.ktx2".into(),
                    texels_per_cell: 2,
                    used_texels: 2,
                    darkness: 0.5,
                }),
                water: None,
            }
        }

        #[test]
        fn wrn_010_t_wrn_02_terrain_streams_visible_patches_and_draws_them_with_every_layer() {
            let gpu = GpuDevice::headless().unwrap();
            let mut textures = TextureCache::new(
                gpu.clone(),
                TextureCacheConfig::default(),
                |id: &AssetId| -> Result<Vec<u8>, String> {
                    Ok(match id.as_str() {
                        "terrain/grass.ktx2" => solid_ktx2([40, 160, 60, 255]),
                        "terrain/rock.ktx2" => solid_ktx2([120, 110, 100, 128]),
                        "terrain/map.ktx2" => solid_ktx2([200, 180, 160, 255]),
                        "terrain/light.ktx2" => solid_ktx2([0, 0, 0, 96]),
                        other => return Err(format!("missing {other}")),
                    })
                },
            )
            .unwrap();
            let world =
                |tile: &str| cs_world::terrain::Terrain::new(asset(tile), Default::default()).unwrap();
            let mut draw = TerrainDraw::new(world("terrain/grass.ktx2"), &mut textures).unwrap();
            textures.finish_pending(Duration::from_secs(60)).unwrap();
            assert_eq!(draw.terrain().asset().header.samples_per_side, SIDE);

            let size = PixelSize::new(64, 64);
            let options = RenderOptions::default();
            let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
            let target = renderer.create_target(size).unwrap();
            let mut offscreen = OffscreenTarget::with_device(&gpu, size, options).unwrap();
            let settings = TerrainRenderSettings {
                window: 3,
                ..TerrainRenderSettings::default()
            };
            let mut render = |draw: &mut TerrainDraw, eye: Vec3, look: Vec3| {
                let camera = Camera::perspective(eye, look, Vec3::Y, 1.2, 1.0, 0.1, 200.0).unwrap();
                draw.prepare(&gpu, WorldView::new(camera), settings).unwrap();
                let mut frame = renderer.begin_frame(
                    Scene {
                        camera,
                        lighting: Default::default(),
                        ambient: [2.0; 3],
                        fog: None,
                    },
                    MaterialDefaults::default(),
                    PassSettings::default(),
                );
                draw.submit(&mut frame, &[]).unwrap();
                let prepared = target
                    .prepare(frame, wgpu::Color::TRANSPARENT, |_, _| {})
                    .unwrap();
                offscreen
                    .render(wgpu::Color::TRANSPARENT, |pass| prepared.present(pass))
                    .unwrap();
                let image = offscreen.read_back().unwrap();
                image
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|pixel| pixel[3] > 0)
                    .count()
            };

            // Above the middle, looking down at the terrain: the centre patches are drawn and cover the view.
            let covered = render(&mut draw, Vec3::new(20.0, 30.0, 20.5), Vec3::new(20.0, 0.0, 20.0));
            assert!(covered > 64 * 64 * 9 / 10, "{covered} pixels covered");
            let visible = draw.visible_patches().len();
            assert!(visible > 0 && visible <= 25, "{visible} of the 25 patches");
            assert!(
                draw.visible_patches()
                    .iter()
                    .any(|patch| patch.level == DetailLevel::One)
            );
            let mut triangles = 0;
            draw.for_each_triangle(|_| triangles += 1);
            assert!(triangles >= 2 * 8 * 8, "{triangles} triangles");

            // Looking away from the terrain, nothing of it is visible or drawn.
            let covered = render(
                &mut draw,
                Vec3::new(20.0, 30.0, 20.0),
                Vec3::new(20.0, 60.0, 20.5),
            );
            assert_eq!(covered, 0);
            assert!(draw.visible_patches().is_empty());
            let mut triangles = 0;
            draw.for_each_triangle(|_| triangles += 1);
            assert_eq!(triangles, 0);

            // Low over a corner, looking across: the near patches are drawn at full detail.
            let covered = render(&mut draw, Vec3::new(2.0, 12.0, 2.0), Vec3::new(30.0, 0.0, 30.0));
            assert!(covered > 0);
            assert!(!draw.visible_patches().is_empty());
        }
    }
}
