use cs_formats::mesh::{Blend, BlendFactor};
use cs_world::effects::{EffectVertex, TrailVertex};
use glam::{Vec2, Vec4};

use super::{Surface, Varyings, alpha_passes, blend, decode_texel, store, vertex};
use crate::ColourPipeline;
use crate::material::{Material, MaterialDefaults};
use crate::shading::{Camera, Light, Mat4, Scene, Vertex};

/// Evaluate an effect vertex with ambient-only lighting and unchanged vertex alpha (FXR-070).
pub fn effect_vertex(
    input: EffectVertex,
    model: Mat4,
    material: &Material,
    scene: Scene,
    lights: &[Light],
    pipeline: ColourPipeline,
) -> Varyings {
    let colour = decode_texel(input.colour, true, pipeline).to_array();
    let mut output = vertex(
        Vertex {
            position: input.position.to_array(),
            normal: [0.0; 3],
            uv0: input.uv.to_array(),
            colour,
            ..Vertex::default()
        },
        model,
        material,
        scene,
        lights,
    );
    let [_, _, _, alpha] = colour;
    output.colour.w = alpha;
    output
}

impl Surface {
    /// Reference a single-sample FXR-074 line with in-volume endpoints. The reference
    /// chooses the pixel containing the centreline at each major-axis sample. Use lines
    /// away from pixel and endpoint boundaries when comparing native GPU line coverage.
    pub fn line_trail(&mut self, line: [TrailVertex; 2], camera: Camera, defaults: &MaterialDefaults) {
        let clip_from_world = camera.projection * camera.view;
        let clip = line.map(|vertex| clip_from_world * vertex.position.extend(1.0));
        if clip.iter().any(|v| !v.is_finite() || v.w <= 0.0) {
            return;
        }
        let [head, tail] = clip.map(|v| v / v.w);
        let viewport = Vec2::new(self.width as f32, self.height as f32);
        let project = |v: Vec4| (Vec2::new(v.x, -v.y) * 0.5 + Vec2::splat(0.5)) * viewport;
        let start = project(head);
        let end = project(tail);
        let x_major = (end.x - start.x).abs() >= (end.y - start.y).abs();
        let major = |p: Vec2| if x_major { p.x } else { p.y };
        let (from, to) = (major(start), major(end));
        if from == to {
            return;
        }
        let min = (from.min(to) - 0.5).ceil().max(0.0) as u32;
        let max = (from.max(to) - 0.5).ceil().min(major(viewport)) as u32;
        let [head_w, tail_w] = clip.map(|v| v.w.recip());
        let [head_colour, tail_colour] = line.map(|v| decode_texel(v.colour, true, self.pipeline));
        for pixel in min..max {
            let t = (pixel as f32 + 0.5 - from) / (to - from);
            let point = start.lerp(end, t);
            let (x, y) = if x_major {
                (pixel, point.y.floor() as u32)
            } else {
                (point.x.floor() as u32, pixel)
            };
            if point.min_element() < 0.0 || x >= self.width || y >= self.height {
                continue;
            }
            let depth = head.z + (tail.z - head.z) * t;
            let index = y as usize * self.width as usize + x as usize;
            let Some((destination, stored_depth)) = self.colour.get_mut(index).zip(self.depth.get(index))
            else {
                continue;
            };
            if depth > *stored_depth || !(0.0..=1.0).contains(&depth) {
                continue;
            }
            let a = (1.0 - t) * head_w;
            let b = t * tail_w;
            let source = (head_colour * a + tail_colour * b) / (a + b);
            if alpha_passes(source.w, defaults.alpha_test) {
                let blend_mode = Blend::Factors {
                    src: BlendFactor::SrcAlpha,
                    dst: BlendFactor::InvSrcAlpha,
                };
                *destination = store(blend(source, *destination, blend_mode), self.pipeline);
            }
        }
    }
}
