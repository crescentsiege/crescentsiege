use std::collections::HashMap;

use cs_formats::environment::{Colour, FogMeasure as EnvMeasure, SnowAddress};
use cs_formats::mesh::{Address, AlphaSource, Blend, BlendFactor, MipFilter};
use cs_render::material::{Material, MaterialDefaults};
use cs_render::shading::{Camera, Fog, FogMeasure, FogMode, Scene, Vertex};
use cs_render::testing::cpu_reference::{self as cpu, Surface, Texture, TriangleMaterial, Varyings};
use cs_render::{ColourPipeline, RgbaImage};
use cs_world::environment::{FogCurve, Frame, ParticleGeometry};
use glam::{Mat4, Vec2, Vec3, Vec4};

pub const ALPHA: Blend = Blend::Factors {
    src: BlendFactor::SrcAlpha,
    dst: BlendFactor::InvSrcAlpha,
};
const ADD: Blend = Blend::Factors {
    src: BlendFactor::One,
    dst: BlendFactor::One,
};

pub fn colour(c: Colour) -> Vec4 {
    cpu::decode_texel(c.0, false, ColourPipeline::Gamma)
}

fn vertex(clip: Vec4, colour: Vec4, uv: Vec2) -> Varyings {
    Varyings {
        clip,
        colour,
        uv0: uv,
        uv2: Vec2::ZERO,
        specular: Vec3::ZERO,
        fog: 1.0,
    }
}

// The REN-062 rasterizer accepts pre-clipped triangles. Clip the fixture polygons
// homogeneously so behind-eye vertices and the camera's near/far planes are exercised.
fn draw(surface: &mut Surface, polygon: &[Varyings], state: TriangleMaterial<'_>) {
    let planes = [
        Vec4::W + Vec4::X,
        Vec4::W - Vec4::X,
        Vec4::W + Vec4::Y,
        Vec4::W - Vec4::Y,
        Vec4::Z,
        Vec4::W - Vec4::Z,
    ];
    let mut polygon = polygon.to_vec();
    for plane in planes {
        let mut clipped = Vec::new();
        for (from, to) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            let d0 = plane.dot(from.clip);
            let d1 = plane.dot(to.clip);
            if d0 >= 0.0 {
                clipped.push(*from);
            }
            if (d0 < 0.0 && d1 > 0.0) || (d0 > 0.0 && d1 < 0.0) {
                let t = d0 / (d0 - d1);
                let mut edge = vertex(
                    from.clip.lerp(to.clip, t),
                    from.colour.lerp(to.colour, t),
                    from.uv0.lerp(to.uv0, t),
                );
                edge.fog = from.fog + (to.fog - from.fog) * t;
                clipped.push(edge);
            }
        }
        polygon = clipped;
    }
    if let Some((first, rest)) = polygon.split_first() {
        for pair in rest.windows(2) {
            surface.triangle([*first, pair[0], pair[1]], state);
        }
    }
}

type Art = HashMap<&'static str, RgbaImage>;

pub struct SkyCase<'a> {
    pub camera: Camera,
    pub forward: Vec3,
    pub pixels: [u32; 2],
    pub square_cull: bool,
    pub star_size: f32,
    pub art: &'a Art,
}

impl SkyCase<'_> {
    pub fn image(&self, frame: &Frame<'_>) -> RgbaImage {
        let [width, height] = self.pixels;
        let viewport = Vec2::new(width as f32, height as f32);
        let pipeline = ColourPipeline::Gamma;
        let mut target = Surface::new(width, height, pipeline, colour(frame.sky_colour)).unwrap();
        let sky_view = self.camera.view * Mat4::from_translation(self.camera.eye);
        let clip = |p: Vec3| self.camera.projection * (sky_view * p.extend(1.0));
        let defaults = MaterialDefaults {
            mip_filter: MipFilter::None,
            ..MaterialDefaults::default()
        };
        let mut material = Material::default();
        material.two_sided = true;
        material.depth_test = false;
        material.depth_write = false;
        material.blend = ALPHA;
        material.fog = false;
        material.alpha_source = AlphaSource::VertexTimesTexture;
        let mut sky_draw = |poly: &[Varyings], material: &Material, image: Option<&RgbaImage>| {
            draw(
                &mut target,
                poly,
                TriangleMaterial {
                    material,
                    defaults: &defaults,
                    first: image.map(|p| Texture {
                        srgb: true,
                        mips: std::slice::from_ref(p),
                    }),
                    second: None,
                    fog: None,
                },
            );
        };

        let select = |side, height, opacity| {
            let right = self.forward.cross(Vec3::Y);
            let p = self.forward * 1.5 + right * side + Vec3::Y * height;
            vertex(clip(p), colour(frame.fog_colour).with_w(opacity), Vec2::ZERO)
        };
        for (top, bottom, top_alpha) in [(0.5, 0.1, 0.0), (0.1, -5.0, 1.0)] {
            let panel = [
                select(3.5, top, top_alpha),
                select(3.5, bottom, 1.0),
                select(-3.5, bottom, 1.0),
                select(-3.5, top, top_alpha),
            ];
            sky_draw(&panel, &material, None);
        }

        let screen = |ndc: Vec4| Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * viewport / 2.0;
        let bill = |projected: Vec4, extent: f32, tint, origin: Vec2, span: Vec2| {
            let corners = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
            corners.map(|corner| {
                let offset = (2.0 * corner - 1.0) * extent;
                let position = projected + (offset * Vec2::new(2.0, -2.0) / viewport).extend(0.0).extend(0.0);
                vertex(position, tint, origin + corner * span)
            })
        };
        for star in frame.visible_stars() {
            let p = clip(Vec3::from_array(star.position));
            if p.w > 0.0 && p.z >= 0.0 && p.z <= p.w && p.x.abs() <= p.w && p.y.abs() <= p.w {
                let quad = bill(
                    p / p.w,
                    self.star_size / 2.0,
                    colour(star.colour),
                    Vec2::ZERO,
                    Vec2::ZERO,
                );
                sky_draw(&quad, &material, None);
            }
        }

        let moon_span = Vec2::ONE / Vec2::from_array(frame.sky.moon_grid.map(f32::from));
        let moon_origin = Vec2::new(f32::from(frame.moon.column), f32::from(frame.moon.row)) * moon_span;
        let moon = (
            &frame.sky.moon,
            frame.moon.direction,
            frame.moon.size,
            Vec4::ONE,
            moon_origin,
            moon_span,
            ALPHA,
        );
        let assets = [&frame.sky.sun_disc, &frame.sky.sun_glow, &frame.sky.sun_flare];
        let sun = assets.into_iter().zip(frame.sun_parts).map(|(art, part)| {
            (
                art,
                frame.sun_direction,
                part.size,
                colour(part.colour),
                Vec2::ZERO,
                Vec2::ONE,
                ADD,
            )
        });
        material.address = Some(Address::Clamp);
        for (art, direction, size, tint, origin, span, blend) in std::iter::once(moon).chain(sun) {
            let p = clip(Vec3::from_array(direction) * 5.0);
            if p.w <= 0.0 || p.z < 0.0 || p.z > p.w {
                continue;
            }
            let ndc = p / p.w;
            let c = screen(ndc).trunc();
            let h = (width as f32 * size * 0.5).floor();
            let lower = if self.square_cull { width } else { height } as f32;
            if h == 0.0 || c.x + h < 0.0 || c.x - h > width as f32 || c.y + h < 0.0 || c.y - h > lower {
                continue;
            }
            material.blend = blend;
            let centre = (c + Vec2::splat(0.5)) / viewport * 2.0 - 1.0;
            let snapped = Vec4::new(centre.x, -centre.y, ndc.z, 1.0);
            let quad = bill(snapped, h, tint, origin, span);
            sky_draw(&quad, &material, Some(&self.art[art.as_str()]));
        }

        material.address = Some(Address::Wrap);
        material.blend = ALPHA;
        let angles = frame.sky.cloud_rotation.sin_cos();
        let mut dome = Vec::new();
        for radius in [24.0, 8.0] {
            let y = 5.0 + if radius < 24.0 { 8.0 / 3.0_f32.sqrt() } else { 0.0 };
            for (x, z) in [
                (-radius, radius),
                (radius, radius),
                (radius, -radius),
                (-radius, -radius),
            ] {
                let (sin, cos) = angles;
                let p = Vec3::new(cos * x + sin * z, y, cos * z - sin * x);
                let uv = Vec2::new((x + 24.0) / 12.0, (24.0 - z) / 12.0);
                dome.push((clip(p), uv));
            }
        }
        let layers = [
            Some((frame.clouds[0], frame.clouds[0].texture, frame.clouds[0].alpha)),
            Some((frame.clouds[1], frame.clouds[1].texture, frame.clouds[1].alpha)),
            frame
                .clouds
                .into_iter()
                .find_map(|layer| layer.incoming.map(|to| (layer, to.texture, to.alpha))),
        ];
        for (layer, texture, opacity) in layers.into_iter().flatten() {
            let image = &self.art[frame.sky.clouds[usize::from(texture)].as_str()];
            let at = |i: usize| {
                let (clip, uv) = dome[i];
                let a = if i < 4 { 0.0 } else { opacity };
                vertex(
                    clip,
                    colour(layer.colour).with_w(a),
                    uv + Vec2::from_array(layer.uv_offset),
                )
            };
            // The four sides are split from the inner vertex on their leading corner.
            for outer in 0..4 {
                let next = (outer + 1) % 4;
                sky_draw(&[at(outer), at(outer + 4), at(next)], &material, Some(image));
                sky_draw(&[at(next), at(outer + 4), at(next + 4)], &material, Some(image));
            }
            sky_draw(&[at(4), at(7), at(5)], &material, Some(image));
            sky_draw(&[at(5), at(7), at(6)], &material, Some(image));
        }
        target.image()
    }
}

fn fog(frame: &Frame<'_>) -> Option<Fog> {
    frame.weather_fog.then(|| Fog {
        mode: match frame.fog.curve {
            FogCurve::Linear { start, end } => FogMode::Linear {
                start: start as f32,
                end: end as f32,
            },
            FogCurve::Exp { density } => FogMode::Exp { density },
            FogCurve::Exp2 { density } => FogMode::Exp2 { density },
        },
        measure: match frame.fog.measure {
            EnvMeasure::Depth => FogMeasure::Depth,
            EnvMeasure::Range => FogMeasure::Range,
        },
        colour: frame.fog.colour.map(|c| f32::from(c) / 255.0),
    })
}

pub fn tiles(frame: &Frame<'_>, eye: Vec3) -> impl Iterator<Item = Vec3> {
    let w = frame.weather_asset.box_size;
    let cell = (Vec2::new(eye.x, eye.z) / w).floor();
    (-1..=1).flat_map(move |row| {
        (-1..=1).map(move |column| {
            let p = (cell + Vec2::new(column as f32, row as f32) + Vec2::splat(0.5)) * w;
            Vec3::new(p.x, 0.0, p.y)
        })
    })
}

pub fn weather_triangles(
    frame: &Frame<'_>,
    scene: Scene,
    pixels: [u32; 2],
    pipeline: ColourPipeline,
    art: &Art,
) -> RgbaImage {
    let [width, height] = pixels;
    let scene = Scene {
        fog: fog(frame),
        ..scene
    };
    let mut target = Surface::new(width, height, pipeline, colour(frame.sky_colour)).unwrap();
    let defaults = MaterialDefaults {
        mip_filter: MipFilter::None,
        ..MaterialDefaults::default()
    };
    let mut material = Material::default();
    material.lit = false;
    material.fog = scene.fog.is_some();
    material.two_sided = true;
    material.depth_write = false;
    material.alpha_source = AlphaSource::VertexTimesTexture;
    material.blend = ALPHA;
    let snow = &art[frame.weather_asset.snow_texture.as_str()];
    // Embed one ring of border texels around the image. The regular CPU bilinear
    // sampler then produces the border weights at both edges without a special mode.
    let border = bordered(snow, frame.weather_asset.snow_border);
    let particles: Vec<_> = frame.particles().collect();
    for is_snow in [true, false] {
        for tile in tiles(frame, scene.camera.eye) {
            for particle in &particles {
                let (positions, mut uv, image, address, srgb) = match *particle {
                    ParticleGeometry::Snow { vertices } if is_snow => {
                        let uv = [Vec2::new(0.5, 0.0), Vec2::ONE, Vec2::Y];
                        match frame.weather_asset.snow_address {
                            SnowAddress::Wrap => (vertices, uv, snow, Address::Wrap, true),
                            SnowAddress::Clamp => (vertices, uv, snow, Address::Clamp, true),
                            SnowAddress::Border => (vertices, uv, &border, Address::Clamp, false),
                        }
                    }
                    ParticleGeometry::Petal { vertices, texture } if !is_snow => {
                        let uv = [Vec2::new(0.5, 0.05), Vec2::splat(0.95), Vec2::new(0.05, 0.95)];
                        let image = &art[frame.weather_asset.petal_textures[usize::from(texture)].as_str()];
                        (vertices, uv, image, Address::Clamp, true)
                    }
                    _ => continue,
                };
                if is_snow && frame.weather_asset.snow_address == SnowAddress::Border {
                    for uv in &mut uv {
                        *uv = (*uv * Vec2::new(snow.width as f32, snow.height as f32) + 1.0)
                            / Vec2::new(border.width as f32, border.height as f32);
                    }
                }
                material.address = Some(address);
                let verts: [_; 3] = std::array::from_fn(|i| {
                    let v = Vertex {
                        position: (Vec3::from_array(positions[i].map(|v| v as f32)) + tile).to_array(),
                        uv0: uv[i].to_array(),
                        ..Vertex::default()
                    };
                    cpu::vertex(v, Mat4::IDENTITY, &material, scene, &[])
                });
                draw(
                    &mut target,
                    &verts,
                    TriangleMaterial {
                        material: &material,
                        defaults: &defaults,
                        fog: scene.fog,
                        first: Some(Texture {
                            srgb,
                            mips: std::slice::from_ref(image),
                        }),
                        second: None,
                    },
                );
            }
        }
    }
    target.image()
}

fn bordered(image: &RgbaImage, border: Colour) -> RgbaImage {
    let width = image.width + 2;
    let height = image.height + 2;
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            if x == 0 || x == width - 1 || y == 0 || y == height - 1 {
                rgba.extend(border.0);
            } else {
                let i = ((x - 1 + (y - 1) * image.width) * 4) as usize;
                rgba.extend_from_slice(&image.rgba[i..i + 4]);
            }
        }
    }
    RgbaImage { width, height, rgba }
}

pub fn rain(frame: &Frame<'_>, camera: Camera, [width, height]: [u32; 2]) -> RgbaImage {
    let pipeline = ColourPipeline::Gamma;
    let mut rgba = frame.sky_colour.0.repeat((width * height) as usize);
    let [tail_colour, head_colour] = frame.weather_asset.rain_colours.map(colour);
    // A top-down orthographic view projects the fixture's +X drift as horizontal
    // one-pixel lines. Analytically cover the pixel centres along each segment.
    for tile in tiles(frame, camera.eye) {
        for particle in frame.particles() {
            let ParticleGeometry::Rain { tail, head } = particle else {
                continue;
            };
            let project = |p: [f64; 3]| {
                let p = Vec3::from_array(p.map(|v| v as f32)) + tile;
                let clip = camera.projection * (camera.view * p.extend(1.0));
                Vec2::new(
                    (clip.x + 1.0) * width as f32 / 2.0,
                    (1.0 - clip.y) * height as f32 / 2.0,
                )
            };
            let a = project(tail);
            let b = project(head);
            assert!((a.y - b.y).abs() < 0.0001);
            let y = a.y.floor() as u32;
            assert!(y < height);
            for x in (a.x - 0.5).ceil() as u32..(b.x - 0.5).ceil().min(width as f32) as u32 {
                let pixel = (y * width + x) as usize * 4;
                let dest = cpu::decode_texel(rgba[pixel..pixel + 4].try_into().unwrap(), false, pipeline);
                let source = tail_colour.lerp(head_colour, (x as f32 + 0.5 - a.x) / (b.x - a.x));
                rgba[pixel..pixel + 4]
                    .copy_from_slice(&cpu::display_pixel(cpu::blend(source, dest, ALPHA), pipeline));
            }
        }
    }
    RgbaImage { width, height, rgba }
}
