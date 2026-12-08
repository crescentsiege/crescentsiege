//! Scalar reference for the classic model (REN-062).
//!
//! Colour samples, material colours and lighting use the selected working space. The
//! triangle helper accepts in-volume vertices and uses single-sample pixel centres.

mod effects;

use cs_formats::mesh::{
    Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Comparison, Filter, MipFilter, Sampling,
    Texture2Mode, Texture2Uv,
};
use glam::{Vec2, Vec3, Vec4};

use crate::material::{Material, MaterialDefaults};
use crate::shading::{Fog, FogMeasure, FogMode, Light, LightKind, Mat4, Scene, Vertex};
use crate::{ColourPipeline, RgbaImage};

pub use effects::effect_vertex;

#[derive(Debug, Clone, Copy)]
pub struct Varyings {
    pub clip: Vec4,
    pub colour: Vec4,
    pub specular: Vec3,
    pub uv0: Vec2,
    pub uv2: Vec2,
    pub fog: f32,
}

fn rgb(colour: [f32; 4]) -> Vec3 {
    let [r, g, b, _] = colour;
    Vec3::new(r, g, b)
}

fn light_at(light: LightKind, world: Vec3) -> (Vec3, f32) {
    let (position, range, attenuation, spot) = match light {
        LightKind::Directional { direction } => return (-direction.normalize_or_zero(), 1.0),
        LightKind::Point {
            position,
            range,
            attenuation,
        } => (position, range, attenuation, None),
        LightKind::Spot {
            position,
            direction,
            range,
            attenuation,
            inner,
            outer,
            falloff,
        } => (
            position,
            range,
            attenuation,
            Some((direction, inner, outer, falloff)),
        ),
    };
    let offset = position - world;
    let distance = offset.length();
    let [a0, a1, a2] = attenuation;
    let denominator = a0 + a1 * distance + a2 * distance * distance;
    if distance > range || denominator <= 0.0 {
        return (Vec3::ZERO, 0.0);
    }
    let to_light = offset.normalize_or_zero();
    let mut strength = denominator.recip();
    if let Some((direction, inner, outer, falloff)) = spot {
        let alignment = -to_light.dot(direction.normalize_or_zero());
        let inside = (inner / 2.0).cos();
        let outside = (outer / 2.0).cos();
        if alignment < inside {
            strength *= if alignment <= outside {
                0.0
            } else {
                ((alignment - outside) / (inside - outside)).powf(falloff.max(0.0))
            };
        }
    }
    (to_light, strength)
}

fn fog_visibility(fog: Fog, eye_position: Vec3) -> f32 {
    let distance = match fog.measure {
        FogMeasure::Depth => (-eye_position.z).max(0.0),
        FogMeasure::Range => eye_position.length(),
    };
    match fog.mode {
        FogMode::Linear { start, end } if end <= start => f32::from(distance <= start),
        FogMode::Linear { start, end } => ((end - distance) / (end - start)).clamp(0.0, 1.0),
        FogMode::Exp { density } => (-density * distance).exp().min(1.0),
        FogMode::Exp2 { density } => (-(density * distance).powi(2)).exp(),
    }
}

/// Evaluate one vertex before interpolation.
pub fn vertex(input: Vertex, model: Mat4, material: &Material, scene: Scene, lights: &[Light]) -> Varyings {
    let world = model * Vec3::from_array(input.position).extend(1.0);
    let eye_position = scene.camera.view * world;
    let object_normal = Vec3::from_array(input.normal) * input.normal_scale;
    let mut normal = model.inverse().transpose().transform_vector3(object_normal);
    if !normal.is_finite() {
        normal = Vec3::ZERO;
    }
    if scene.lighting.normalize_normals {
        normal = normal.normalize_or_zero();
    }
    let mut colour = Vec4::from_array(input.colour);
    let mut specular = Vec3::ZERO;
    if material.lit {
        let to_eye = (scene.camera.eye - world.truncate()).normalize_or_zero();
        let mut ambient = Vec3::from_array(scene.ambient);
        let mut diffuse = Vec3::ZERO;
        for light in scene.lighting.active_lights(lights) {
            let (to_light, strength) = light_at(light.kind, world.truncate());
            ambient += Vec3::from_array(light.ambient) * strength;
            diffuse += Vec3::from_array(light.diffuse) * strength * normal.dot(to_light).clamp(0.0, 1.0);
            if material.specular_power > 0.0 {
                let half = (to_light + to_eye).normalize_or_zero();
                let alignment = normal.dot(half).max(0.0);
                specular +=
                    Vec3::from_array(light.specular) * strength * alignment.powf(material.specular_power);
            }
        }
        let [_, _, _, alpha] = material.diffuse;
        colour = (rgb(material.ambient) * ambient + rgb(material.diffuse) * diffuse + rgb(material.emissive))
            .clamp(Vec3::ZERO, Vec3::ONE)
            .extend(alpha);
        specular = (specular * rgb(material.specular)).clamp(Vec3::ZERO, Vec3::ONE);
    }
    let uv0 = Vec2::from_array(input.uv0);
    let uv2 = match material.texture2.as_ref().map(|stage| stage.uv) {
        None | Some(Texture2Uv::Uv0) => uv0,
        Some(Texture2Uv::Uv1) => Vec2::from_array(input.uv1),
        Some(Texture2Uv::Reflection) => {
            let normal = scene.camera.view.transform_vector3(normal).normalize_or_zero();
            let incident = eye_position.truncate().normalize_or_zero();
            let reflection = incident - 2.0 * incident.dot(normal) * normal;
            (reflection.truncate() * Vec2::new(0.5, -0.5)) + Vec2::splat(0.5)
        }
    };
    Varyings {
        clip: scene.camera.projection * eye_position,
        colour,
        specular,
        uv0,
        uv2,
        fog: scene
            .fog
            .map_or(1.0, |fog| fog_visibility(fog, eye_position.truncate())),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Fragment {
    pub colour: Vec4,
    pub specular: Vec3,
    pub uv0: Vec2,
    pub uv2: Vec2,
    pub fog: f32,
}

/// Interpolate with screen-space barycentric weights and reciprocal clip w.
pub fn interpolate(vertices: [Varyings; 3], weights: [f32; 3]) -> Fragment {
    let [a, b, c] = vertices;
    let [x, y, z] = weights;
    let x = x / a.clip.w;
    let y = y / b.clip.w;
    let z = z / c.clip.w;
    let total = x + y + z;
    Fragment {
        colour: (a.colour * x + b.colour * y + c.colour * z) / total,
        specular: (a.specular * x + b.specular * y + c.specular * z) / total,
        uv0: (a.uv0 * x + b.uv0 * y + c.uv0 * z) / total,
        uv2: (a.uv2 * x + b.uv2 * y + c.uv2 * z) / total,
        fog: (a.fog * x + b.fog * y + c.fog * z) / total,
    }
}

fn alpha_passes(alpha: f32, test: AlphaTest) -> bool {
    let AlphaTest::Compare(comparison, reference) = test else {
        return true;
    };
    match comparison {
        Comparison::Never => false,
        Comparison::Less => alpha < reference,
        Comparison::Equal => alpha == reference,
        Comparison::LessEqual => alpha <= reference,
        Comparison::Greater => alpha > reference,
        Comparison::NotEqual => alpha != reference,
        Comparison::GreaterEqual => alpha >= reference,
        Comparison::Always => true,
    }
}

/// Combine the already sampled working-space texels, then apply specular, fog and alpha test.
pub fn fragment(
    input: Fragment,
    material: &Material,
    defaults: &MaterialDefaults,
    first: Option<Vec4>,
    second: Option<Vec4>,
    fog: Option<Fog>,
) -> Option<Vec4> {
    fragment_with_base_op(input, material, defaults, first, second, fog, None)
}

fn combine_texture(colour: Vec3, sample: Vec4, mode: Texture2Mode) -> Vec3 {
    let texel = sample.truncate();
    match mode {
        Texture2Mode::Modulate => colour * texel,
        Texture2Mode::Modulate2x => colour * texel * 2.0,
        Texture2Mode::Add => colour + texel,
        Texture2Mode::BlendByAlpha => colour.lerp(texel, sample.w),
    }
}

/// Evaluate a fragment with the optional base RGB operation used by the draw.
pub fn fragment_with_base_op(
    input: Fragment,
    material: &Material,
    defaults: &MaterialDefaults,
    first: Option<Vec4>,
    second: Option<Vec4>,
    fog: Option<Fog>,
    base_op: Option<Texture2Mode>,
) -> Option<Vec4> {
    let diffuse = input.colour.truncate();
    let mut colour = first.map_or(diffuse, |base| match base_op {
        Some(op) => combine_texture(diffuse, base, op),
        None => {
            let texel = base.truncate();
            let combined = match material.colour_op {
                ColourOp::Modulate => diffuse * texel,
                ColourOp::Modulate2x => 2.0 * diffuse * texel,
                ColourOp::Add => diffuse + texel,
                ColourOp::AddSigned => diffuse + texel - Vec3::splat(0.5),
                ColourOp::ModulateAdd => diffuse * texel + diffuse,
                ColourOp::Texture => texel,
                ColourOp::TextureSquared => texel * texel,
                ColourOp::Diffuse => diffuse,
            };
            combined.clamp(Vec3::ZERO, Vec3::ONE)
        }
    });
    if let Some((stage, second)) = material.texture2.as_ref().zip(second) {
        colour = combine_texture(colour, second, stage.mode);
    }
    let alpha = first.map_or(input.colour.w, |base| match material.alpha_source {
        AlphaSource::Texture => base.w,
        AlphaSource::Vertex => input.colour.w,
        AlphaSource::VertexTimesTexture => input.colour.w * base.w,
    });
    if !alpha_passes(alpha, material.alpha_test_or(defaults)) {
        return None;
    }
    colour = (colour + input.specular).clamp(Vec3::ZERO, Vec3::ONE);
    if let Some(fog) = fog.filter(|_| material.fog) {
        colour = Vec3::from_array(fog.colour).lerp(colour, input.fog);
    }
    Some(colour.extend(alpha))
}

fn factor(factor: BlendFactor, src: Vec4, dst: Vec4) -> Vec4 {
    match factor {
        BlendFactor::Zero => Vec4::ZERO,
        BlendFactor::One => Vec4::ONE,
        BlendFactor::SrcColour => src,
        BlendFactor::InvSrcColour => Vec4::ONE - src,
        BlendFactor::SrcAlpha => Vec4::splat(src.w),
        BlendFactor::InvSrcAlpha => Vec4::splat(1.0 - src.w),
        BlendFactor::DstColour => dst,
        BlendFactor::InvDstColour => Vec4::ONE - dst,
        BlendFactor::DstAlpha => Vec4::splat(dst.w),
        BlendFactor::InvDstAlpha => Vec4::splat(1.0 - dst.w),
    }
}

/// Blend one working-space pixel. The caller can quantize to the scene attachment afterwards.
pub fn blend(source: Vec4, destination: Vec4, blend: Blend) -> Vec4 {
    match blend {
        Blend::Opaque => source,
        Blend::Factors { src, dst } => {
            source * factor(src, source, destination) + destination * factor(dst, source, destination)
        }
    }
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(channel: f32) -> f32 {
    if channel <= 0.0031308 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

fn unorm(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn authored_rgba(colour: [f32; 4], pipeline: ColourPipeline) -> [f32; 4] {
    let [r, g, b, a] = colour;
    let [r, g, b] = authored_rgb([r, g, b], pipeline);
    [r, g, b, a]
}

pub fn authored_rgb(colour: [f32; 3], pipeline: ColourPipeline) -> [f32; 3] {
    if pipeline == ColourPipeline::Linear {
        colour.map(srgb_to_linear)
    } else {
        colour
    }
}

pub fn authored_scene(mut scene: Scene, pipeline: ColourPipeline) -> Scene {
    scene.ambient = authored_rgb(scene.ambient, pipeline);
    if let Some(fog) = &mut scene.fog {
        fog.colour = authored_rgb(fog.colour, pipeline);
    }
    scene
}

pub fn authored_material(mut material: Material, pipeline: ColourPipeline) -> Material {
    material.ambient = authored_rgba(material.ambient, pipeline);
    material.diffuse = authored_rgba(material.diffuse, pipeline);
    material.emissive = authored_rgba(material.emissive, pipeline);
    material.specular = authored_rgba(material.specular, pipeline);
    material
}

pub fn authored_light(mut light: Light, pipeline: ColourPipeline) -> Light {
    light.diffuse = authored_rgb(light.diffuse, pipeline);
    light.ambient = authored_rgb(light.ambient, pipeline);
    light.specular = authored_rgb(light.specular, pipeline);
    light
}

pub fn decode_texel([r, g, b, a]: [u8; 4], srgb: bool, pipeline: ColourPipeline) -> Vec4 {
    let rgb = [r, g, b].map(|v| {
        let channel = f32::from(v) / 255.0;
        if srgb && pipeline == ColourPipeline::Linear {
            srgb_to_linear(channel)
        } else {
            channel
        }
    });
    Vec3::from_array(rgb).extend(f32::from(a) / 255.0)
}

pub fn display_pixel(colour: Vec4, pipeline: ColourPipeline) -> [u8; 4] {
    let [r, g, b, a] = colour.to_array();
    let encode = |channel: f32| {
        unorm(if pipeline == ColourPipeline::Linear {
            linear_to_srgb(channel)
        } else {
            channel
        })
    };
    [encode(r), encode(g), encode(b), unorm(a)]
}

/// Reference sampler for a synthetic image or mip chain. LOD is supplied before material bias.
#[derive(Debug, Clone, Copy)]
pub struct Texture<'a> {
    pub mips: &'a [RgbaImage],
    pub srgb: bool,
}

impl Texture<'_> {
    pub fn sample(self, uv: Vec2, lod: f32, sampling: Sampling, pipeline: ColourPipeline) -> Option<Vec4> {
        let max_mip = self.mips.len().checked_sub(1)?;
        let level = (lod + sampling.lod_bias).clamp(0.0, max_mip as f32);
        let integer = match sampling.mip_filter {
            MipFilter::None => 0,
            MipFilter::Point => level.round() as usize,
            MipFilter::Linear => level.floor() as usize,
        };
        let fetch = |level| sample_image(self.mips.get(level)?, uv, sampling, self.srgb, pipeline);
        let first = fetch(integer)?;
        if sampling.mip_filter == MipFilter::Linear && integer < max_mip {
            Some(first.lerp(fetch(integer + 1)?, level.fract()))
        } else {
            Some(first)
        }
    }
}

fn addressed(position: i64, size: u32, address: Address) -> usize {
    let size = i64::from(size);
    match address {
        Address::Wrap => position.rem_euclid(size) as usize,
        Address::Clamp => position.clamp(0, size - 1) as usize,
        Address::Mirror => {
            let forward = position.rem_euclid(size * 2);
            forward.min(size * 2 - 1 - forward) as usize
        }
    }
}

fn sample_image(
    image: &RgbaImage,
    uv: Vec2,
    sampling: Sampling,
    srgb: bool,
    pipeline: ColourPipeline,
) -> Option<Vec4> {
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let texel = |x, y| {
        let x = addressed(x, image.width, sampling.address);
        let y = addressed(y, image.height, sampling.address);
        let pixel = y.checked_mul(image.width as usize)?.checked_add(x)?;
        let rgba = *image.rgba.as_chunks::<4>().0.get(pixel)?;
        Some(decode_texel(rgba, srgb, pipeline))
    };
    let x = uv.x * image.width as f32;
    let y = uv.y * image.height as f32;
    if sampling.filter == Filter::Point {
        return texel(x.floor() as i64, y.floor() as i64);
    }
    let x = x - 0.5;
    let y = y - 0.5;
    let ix = x.floor() as i64;
    let iy = y.floor() as i64;
    let dx = x - x.floor();
    let dy = y - y.floor();
    let nx = ix.saturating_add(1);
    let ny = iy.saturating_add(1);
    Some(
        texel(ix, iy)?
            .lerp(texel(nx, iy)?, dx)
            .lerp(texel(ix, ny)?.lerp(texel(nx, ny)?, dx), dy),
    )
}

/// Single-sample triangle reference used to build expected images for small synthetic scenes.
#[derive(Debug)]
pub struct Surface {
    width: u32,
    height: u32,
    pipeline: ColourPipeline,
    colour: Vec<Vec4>,
    depth: Vec<f32>,
}

#[derive(Debug, Clone, Copy)]
pub struct TriangleMaterial<'a> {
    pub material: &'a Material,
    pub defaults: &'a MaterialDefaults,
    pub first: Option<Texture<'a>>,
    pub second: Option<Texture<'a>>,
    pub fog: Option<Fog>,
}

impl Surface {
    pub fn pipeline(&self) -> ColourPipeline {
        self.pipeline
    }

    pub fn new(width: u32, height: u32, pipeline: ColourPipeline, clear: Vec4) -> Option<Self> {
        let count = (width as usize).checked_mul(height as usize)?;
        let mut colour = Vec::new();
        let mut depth = Vec::new();
        colour.try_reserve_exact(count).ok()?;
        depth.try_reserve_exact(count).ok()?;
        colour.resize(count, store(clear, pipeline));
        depth.resize(count, 1.0);
        Some(Self {
            width,
            height,
            pipeline,
            colour,
            depth,
        })
    }

    /// Rasterise a triangle contained in the clip volume. The expected scenes submit triangles
    /// in known draw order and use the top-left fill convention.
    pub fn triangle(&mut self, vertices: [Varyings; 3], state: TriangleMaterial<'_>) {
        self.triangle_with_base_op(vertices, state, None);
    }

    /// Rasterise a triangle using the same base RGB override as the draw.
    pub fn triangle_with_base_op(
        &mut self,
        mut vertices: [Varyings; 3],
        state: TriangleMaterial<'_>,
        base_op: Option<Texture2Mode>,
    ) {
        if vertices.iter().any(|v| v.clip.w <= 0.0 || !v.clip.is_finite()) {
            return;
        }
        let viewport = Vec2::new(self.width as f32, self.height as f32);
        let project = |v: Varyings| {
            let n = v.clip / v.clip.w;
            (Vec2::new(n.x, -n.y) * 0.5 + Vec2::splat(0.5)) * viewport
        };
        let [a, mut b, mut c] = vertices.map(project);
        let signed_area = edge(a, b, c);
        if signed_area == 0.0 || (signed_area > 0.0 && !state.material.two_sided) {
            return;
        }
        if signed_area < 0.0 {
            std::mem::swap(&mut b, &mut c);
            vertices.swap(1, 2);
        }
        let area = signed_area.abs();
        let min = a.min(b).min(c).max(Vec2::ZERO);
        let max = a.max(b).max(c).min(viewport);
        let depths = vertices.map(|v| v.clip.z / v.clip.w);
        let edges = [(b, c), (c, a), (a, b)];
        let weights = |pixel| edges.map(|(start, end)| edge(start, end, pixel));
        let sampling = state.material.sampling(state.defaults);
        for y in min.y.floor() as u32..max.y.ceil() as u32 {
            for x in min.x.floor() as u32..max.x.ceil() as u32 {
                let pixel = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let w = weights(pixel);
                if edges
                    .into_iter()
                    .zip(w)
                    .any(|((a, b), w)| w < 0.0 || (w == 0.0 && !top_left(a, b)))
                {
                    continue;
                }
                let barycentric = w.map(|w| w / area);
                let depth = depths
                    .into_iter()
                    .zip(barycentric)
                    .map(|(z, w)| z * w)
                    .sum::<f32>();
                let index = y as usize * self.width as usize + x as usize;
                let Some((destination, stored_depth)) =
                    self.colour.get_mut(index).zip(self.depth.get_mut(index))
                else {
                    continue;
                };
                if state.material.depth_test && depth > *stored_depth {
                    continue;
                }
                let at = |pixel| interpolate(vertices, weights(pixel).map(|w| w / area));
                let input = interpolate(vertices, barycentric);
                // GPUs estimate the derivatives using 2×2 pixel quads.
                let corner = Vec2::new((x & !1) as f32 + 0.5, (y & !1) as f32 + 0.5);
                let left = at(Vec2::new(corner.x, pixel.y));
                let right = at(Vec2::new(corner.x + 1.0, pixel.y));
                let top = at(Vec2::new(pixel.x, corner.y));
                let bottom = at(Vec2::new(pixel.x, corner.y + 1.0));
                let sample = |texture: Option<Texture<'_>>, uv, dx: Vec2, dy: Vec2| {
                    let texture = texture?;
                    let base = texture.mips.first()?;
                    let size = Vec2::new(base.width as f32, base.height as f32);
                    let lod = (dx * size).length().max((dy * size).length()).log2();
                    texture.sample(uv, lod, sampling, self.pipeline)
                };
                let first = sample(state.first, input.uv0, right.uv0 - left.uv0, bottom.uv0 - top.uv0);
                let second = sample(
                    state.second,
                    input.uv2,
                    right.uv2 - left.uv2,
                    bottom.uv2 - top.uv2,
                );
                if let Some(source) = fragment_with_base_op(
                    input,
                    state.material,
                    state.defaults,
                    first,
                    second,
                    state.fog,
                    base_op,
                ) {
                    *destination = store(blend(source, *destination, state.material.blend), self.pipeline);
                    if state.material.depth_write {
                        *stored_depth = depth;
                    }
                }
            }
        }
    }

    pub fn image(&self) -> RgbaImage {
        RgbaImage {
            width: self.width,
            height: self.height,
            rgba: self
                .colour
                .iter()
                .flat_map(|colour| display_pixel(*colour, self.pipeline))
                .collect(),
        }
    }
}

fn edge(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    (b - a).perp_dot(p - a)
}

fn top_left(a: Vec2, b: Vec2) -> bool {
    b.y < a.y || (b.y == a.y && b.x > a.x)
}

fn store(colour: Vec4, pipeline: ColourPipeline) -> Vec4 {
    match pipeline {
        ColourPipeline::Gamma => decode_texel(colour.to_array().map(unorm), false, pipeline),
        ColourPipeline::Linear => colour,
    }
}
