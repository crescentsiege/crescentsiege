//! Rotation-only sky geometry and preparation of sky and weather scene stages.

mod gpu;

use cs_platform::window::PixelSize;
use cs_profile::{Profile, engine::sky as keys};
use cs_world::environment::Frame;
use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::ColourPipeline;
use crate::material::{MaterialDefaults, MaterialTexture};
use crate::passes::ScenePass;
use crate::shading::Camera;
use crate::{GpuDevice, RenderError, RenderOptions, wgpu};

pub(super) use gpu::{Address, DrawKind, Geometry, TextureSet, Vertex};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkySettings {
    pub panel_axis_quirk: bool,
    pub sun_cull_square: bool,
    pub star_size: f32,
}

impl Default for SkySettings {
    fn default() -> Self {
        Self {
            panel_axis_quirk: false,
            sun_cull_square: false,
            star_size: keys::DEFAULT_STAR_SIZE,
        }
    }
}

impl SkySettings {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            panel_axis_quirk: profile.bool(keys::PANEL_AXIS_QUIRK).unwrap_or(false),
            sun_cull_square: profile.bool(keys::SUN_CULL_SQUARE).unwrap_or(false),
            star_size: profile
                .float(keys::STAR_SIZE)
                .map_or(keys::DEFAULT_STAR_SIZE, |value| value as f32),
        }
    }
}

/// GPU pipelines and the most recent horizontal view direction for one scene camera.
///
/// Use the receiving classic renderer's device and render options. Retain this state between
/// frames so the horizon can keep its direction when the camera looks straight up or down.
#[derive(Debug)]
pub struct EnvironmentRenderer {
    gpu: gpu::Renderer,
    panel_forward: Vec3,
    colour_pipeline: ColourPipeline,
    pub settings: SkySettings,
}

impl EnvironmentRenderer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions, settings: SkySettings) -> Result<Self, RenderError> {
        Ok(Self {
            gpu: gpu::Renderer::new(gpu, options)?,
            colour_pipeline: options.color_pipeline,
            panel_forward: Vec3::NEG_Z,
            settings,
        })
    }

    /// Prepare both environment stages. Resolve IDs to 2D filterable views in the active colour
    /// pipeline. An absent view uses white, as in the classic material pipeline.
    pub fn prepare(
        &mut self,
        camera: Camera,
        size: PixelSize,
        frame: &Frame<'_>,
        defaults: &MaterialDefaults,
        texture: impl FnMut(&str) -> Option<MaterialTexture>,
    ) -> Result<PreparedEnvironment, RenderError> {
        self.prepare_with_categories(camera, size, frame, defaults, texture, false)
    }

    pub(crate) fn prepare_with_categories(
        &mut self,
        camera: Camera,
        size: PixelSize,
        frame: &Frame<'_>,
        defaults: &MaterialDefaults,
        mut texture: impl FnMut(&str) -> Option<MaterialTexture>,
        categories: bool,
    ) -> Result<PreparedEnvironment, RenderError> {
        let size = Vec2::new(size.width as f32, size.height as f32);
        let mut view = camera.view;
        view.w_axis = Vec4::W;
        let forward = -view.transpose().z_axis.truncate();
        let horizontal = Vec3::new(forward.x, 0.0, forward.z);
        if self.settings.panel_axis_quirk && forward.x == 0.0 {
            self.panel_forward = Vec3::NEG_Z;
        } else if let Some(forward) = horizontal.try_normalize() {
            self.panel_forward = forward;
        }

        let mut geometry = Geometry::default();
        if size.min_element() > 0.0 {
            let projection = camera.projection * view;
            let colour = |rgba| Vec4::from_array(self.colour_pipeline.decode_rgba8(rgba));
            panels(
                &mut geometry,
                projection,
                self.panel_forward,
                colour(frame.fog_colour.0),
            );
            stars(
                &mut geometry,
                projection,
                size,
                frame,
                self.settings.star_size,
                colour,
            );
            bodies(
                &mut geometry,
                projection,
                size,
                frame,
                self.settings,
                &mut texture,
                colour,
            );
            clouds(&mut geometry, projection, frame, &mut texture, colour);
            super::weather::geometry(&mut geometry, frame, &mut texture, colour);
        }
        let [r, g, b, a] = frame.sky_colour.0.map(|value| f64::from(value) / 255.0);
        let draws = self.gpu.prepare(geometry, defaults, camera, frame, categories)?;
        Ok(PreparedEnvironment {
            draws,
            clear: self.colour_pipeline.decode_clear(wgpu::Color { r, g, b, a }),
        })
    }
}

/// Per-frame geometry and bindings for REN-030 steps 1, 2 and 8.
#[derive(Debug)]
pub struct PreparedEnvironment {
    draws: gpu::Prepared,
    clear: wgpu::Color,
}

impl PreparedEnvironment {
    pub(crate) fn geometry_counts(&self) -> (usize, usize) {
        self.draws.geometry_counts()
    }

    pub fn clear_colour(&self) -> wgpu::Color {
        self.clear
    }

    pub fn record(&self, stage: ScenePass, pass: &mut wgpu::RenderPass<'_>) {
        self.record_stage::<false>(stage, pass);
    }

    pub(crate) fn record_categories(&self, stage: ScenePass, pass: &mut wgpu::RenderPass<'_>) {
        self.record_stage::<true>(stage, pass);
    }

    fn record_stage<const CATEGORIES: bool>(&self, stage: ScenePass, pass: &mut wgpu::RenderPass<'_>) {
        match stage {
            ScenePass::Sky => self.draws.record::<CATEGORIES>(false, pass),
            ScenePass::Weather => self.draws.record::<CATEGORIES>(true, pass),
            _ => {}
        }
    }
}

fn quad([a, b, c, d]: [Vertex; 4]) -> [Vertex; 6] {
    [a, b, c, a, c, d]
}

fn panels(geometry: &mut Geometry, projection: Mat4, forward: Vec3, fog: Vec4) {
    let centre = forward * 1.5;
    let right = forward.cross(Vec3::Y) * 3.5;
    let vertex = |side: Vec3, y: f32, alpha: f32| {
        let position = centre + side + Vec3::Y * y;
        let rgba = fog.with_w(alpha);
        Vertex::new(projection * position.extend(1.0), rgba, Vec2::ZERO)
    };
    let right_edge = vertex(right, 0.1, 1.0);
    let left_edge = vertex(-right, 0.1, 1.0);
    let band = quad([
        vertex(right, 0.5, 0.0),
        right_edge,
        left_edge,
        vertex(-right, 0.5, 0.0),
    ]);
    let lower = quad([
        right_edge,
        vertex(right, -5.0, 1.0),
        vertex(-right, -5.0, 1.0),
        left_edge,
    ]);
    geometry.push(
        band.into_iter().chain(lower),
        DrawKind::Sky,
        TextureSet::default(),
    );
}

fn stars(
    geometry: &mut Geometry,
    projection: Mat4,
    size: Vec2,
    frame: &Frame<'_>,
    pixels: f32,
    colour: impl Fn([u8; 4]) -> Vec4,
) {
    if !pixels.is_finite() || pixels <= 0.0 {
        return;
    }
    let stars = frame.visible_stars().filter_map(|star| {
        let clip = projection * Vec3::from_array(star.position).extend(1.0);
        (visible_depth(clip) && clip.x.abs() <= clip.w && clip.y.abs() <= clip.w)
            .then(|| Vertex::new(clip / clip.w, colour(star.colour.0), pixels / size))
    });
    geometry.push(stars, DrawKind::Stars, TextureSet::default());
}

fn visible_depth(clip: Vec4) -> bool {
    clip.is_finite() && clip.w > 0.0 && (0.0..=clip.w).contains(&clip.z)
}

fn square(clip: Vec4, size: Vec2, fraction: f32, square_cull: bool) -> Option<(Vec2, Vec2)> {
    if !visible_depth(clip) {
        return None;
    }
    let half = (size.x * fraction / 2.0).trunc();
    if half <= 0.0 || !half.is_finite() {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    let centre = ((Vec2::new(ndc.x, -ndc.y) + Vec2::ONE) * size / 2.0).trunc();
    let min = centre - half;
    let max = centre + half;
    let bounds = if square_cull { Vec2::splat(size.x) } else { size };
    (max.cmpge(Vec2::ZERO).all() && min.cmple(bounds).all()).then_some((min, max))
}

fn bodies(
    geometry: &mut Geometry,
    projection: Mat4,
    size: Vec2,
    frame: &Frame<'_>,
    settings: SkySettings,
    texture: &mut impl FnMut(&str) -> Option<MaterialTexture>,
    colour: impl Fn([u8; 4]) -> Vec4,
) {
    let [columns, rows] = frame.sky.moon_grid.map(|count| f32::from(count.max(1)));
    let uv_min = Vec2::new(
        f32::from(frame.moon.column) / columns,
        f32::from(frame.moon.row) / rows,
    );
    let uv_max = uv_min + Vec2::new(1.0 / columns, 1.0 / rows);
    let moon = (
        &frame.sky.moon,
        frame.moon.direction,
        frame.moon.size,
        Vec4::ONE,
        (uv_min, uv_max),
        DrawKind::Sky,
    );
    let sun = [&frame.sky.sun_disc, &frame.sky.sun_glow, &frame.sky.sun_flare]
        .into_iter()
        .zip(frame.sun_parts)
        .map(|(id, part)| {
            (
                id,
                frame.sun_direction,
                part.size,
                colour(part.colour.0),
                (Vec2::ZERO, Vec2::ONE),
                DrawKind::Sun,
            )
        });
    for (id, direction, fraction, colour, (uv0, uv1), kind) in std::iter::once(moon).chain(sun) {
        let centre = projection * (5.0 * Vec3::from_array(direction)).extend(1.0);
        let Some((min, max)) = square(centre, size, fraction, settings.sun_cull_square) else {
            continue;
        };
        let vertex = |x, y, u, v| {
            let ndc = Vec2::new(x, y) / size * 2.0 - 1.0;
            Vertex::new(
                Vec4::new(ndc.x, -ndc.y, centre.z / centre.w, 1.0),
                colour,
                Vec2::new(u, v),
            )
        };
        let vertices = quad([
            vertex(min.x, min.y, uv0.x, uv0.y),
            vertex(max.x, min.y, uv1.x, uv0.y),
            vertex(max.x, max.y, uv1.x, uv1.y),
            vertex(min.x, max.y, uv0.x, uv1.y),
        ]);
        geometry.push(vertices, kind, TextureSet::single(texture(id), Address::Clamp));
    }
}

fn clouds(
    geometry: &mut Geometry,
    projection: Mat4,
    frame: &Frame<'_>,
    texture: &mut impl FnMut(&str) -> Option<MaterialTexture>,
    colour: impl Fn([u8; 4]) -> Vec4,
) {
    const INDICES: [usize; 30] = [
        0, 4, 1, 1, 5, 2, 2, 6, 3, 3, 7, 0, 5, 1, 4, 6, 2, 5, 7, 3, 6, 4, 0, 7, 4, 7, 5, 5, 7, 6,
    ];
    let inner = 5.0 + 8.0 / 3.0_f32.sqrt();
    let positions = [
        [-24.0, 5.0, 24.0],
        [24.0, 5.0, 24.0],
        [24.0, 5.0, -24.0],
        [-24.0, 5.0, -24.0],
        [-8.0, inner, 8.0],
        [8.0, inner, 8.0],
        [8.0, inner, -8.0],
        [-8.0, inner, -8.0],
    ];
    let uv = [
        [0.0, 0.0],
        [4.0, 0.0],
        [4.0, 4.0],
        [0.0, 4.0],
        [4.0 / 3.0, 4.0 / 3.0],
        [8.0 / 3.0, 4.0 / 3.0],
        [8.0 / 3.0, 8.0 / 3.0],
        [4.0 / 3.0, 8.0 / 3.0],
    ];
    let transform = projection * Mat4::from_rotation_y(frame.sky.cloud_rotation);
    let outgoing = frame
        .clouds
        .into_iter()
        .map(|layer| (layer, layer.texture, layer.alpha));
    let incoming = frame
        .clouds
        .into_iter()
        .filter_map(|layer| layer.incoming.map(|blend| (layer, blend.texture, blend.alpha)));
    for (layer, index, alpha) in outgoing.chain(incoming) {
        let Some(id) = frame.sky.clouds.get(usize::from(index)).filter(|_| alpha > 0.0) else {
            continue;
        };
        let offset = Vec2::from_array(layer.uv_offset);
        let tint = colour(layer.colour.0);
        let vertices: Vec<_> = positions
            .into_iter()
            .zip(uv)
            .enumerate()
            .map(|(i, (position, uv))| {
                let clip = transform * Vec3::from_array(position).extend(1.0);
                let tint = tint.with_w(if i < 4 { 0.0 } else { alpha });
                Vertex::new(clip, tint, Vec2::from_array(uv) + offset)
            })
            .collect();
        geometry.push(
            INDICES.into_iter().filter_map(|i| vertices.get(i).copied()),
            DrawKind::Sky,
            TextureSet::single(texture(id), Address::Wrap),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_wrn_08_square_uses_pixel_centre_bounds_and_projected_depth() {
        let size = Vec2::new(160.0, 90.0);
        let at = |x, y, depth, w| {
            let n = Vec2::new(x, y) / size * 2.0 - 1.0;
            Vec4::new(n.x * w, -n.y * w, depth * w, w)
        };
        let fraction = 0.108; // 8.64 truncates to 8.
        let inside = [(-7.75, 45.0), (167.75, 45.0), (80.0, -7.75), (80.0, 97.75)];
        let outside = [(-9.25, 45.0), (169.25, 45.0), (80.0, -9.25), (80.0, 99.25)];
        assert_eq!(
            square(at(22.75, 41.8, 0.5, 2.0), size, fraction, false),
            Some((Vec2::new(14.0, 33.0), Vec2::new(30.0, 49.0)))
        );
        assert_eq!(
            square(at(-8.8, 41.8, 0.5, 2.0), size, fraction, false),
            Some((Vec2::new(-16.0, 33.0), Vec2::new(0.0, 49.0)))
        );
        for (x, y) in inside {
            assert!(square(at(x, y, 0.5, 1.0), size, fraction, false).is_some());
        }
        for (x, y) in outside {
            assert!(square(at(x, y, 0.5, 1.0), size, fraction, false).is_none());
        }
        for quirk in [false, true] {
            assert!(square(at(80.0, 45.0, 0.5, -1.0), size, fraction, quirk).is_none());
            assert!(square(at(80.0, 45.0, -0.1, 1.0), size, fraction, quirk).is_none());
            assert!(square(at(80.0, 45.0, 1.1, 1.0), size, fraction, quirk).is_none());
            assert_eq!(
                square(at(80.0, 150.0, 0.5, 1.0), size, fraction, quirk).is_some(),
                quirk
            );
        }
        assert!(square(at(80.0, 169.25, 0.5, 1.0), size, fraction, true).is_none());
    }
}
