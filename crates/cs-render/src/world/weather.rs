//! Tiled weather particles from the environment frame (WRN-070–073).

use cs_formats::environment::SnowAddress;
use cs_world::environment::{Frame, PETAL_UVS, ParticleGeometry, SNOW_UVS};
use glam::{Vec2, Vec3, Vec4};

use super::sky::{Address, DrawKind, Geometry, TextureSet, Vertex};
use crate::material::MaterialTexture;

// The central tile is [floor(eye / w) * w, (floor(eye / w) + 1) * w).
// The shader adds one tile spacing per instance column and row.
pub(super) fn first_tile(eye: Vec3, w: f32) -> [f32; 2] {
    let side = f64::from(w);
    [eye.x, eye.z].map(|axis| (((f64::from(axis) / side).floor() - 0.5) * side) as f32)
}

pub(super) fn geometry(
    geometry: &mut Geometry,
    frame: &Frame<'_>,
    texture: &mut impl FnMut(&str) -> Option<MaterialTexture>,
    colour: impl Fn([u8; 4]) -> Vec4,
) {
    if !frame.draw_weather_particles {
        return;
    }
    let weather = frame.weather_asset;
    let [tail_colour, head_colour] = weather.rain_colours.map(|rgba| colour(rgba.0));
    let vertex = |position: [f64; 3], colour, uv: [f32; 2]| {
        Vertex::new(
            Vec3::from_array(position.map(|v| v as f32)).extend(1.0),
            colour,
            Vec2::from_array(uv),
        )
    };
    let mut rain = Vec::new();
    let mut snow = Vec::new();
    let mut petals = Vec::new();
    for particle in frame.particles() {
        match particle {
            ParticleGeometry::Rain { tail, head } => {
                rain.extend([
                    vertex(tail, tail_colour, [0.0; 2]),
                    vertex(head, head_colour, [0.0; 2]),
                ]);
            }
            ParticleGeometry::Snow { vertices } => {
                snow.extend(
                    vertices
                        .into_iter()
                        .zip(SNOW_UVS)
                        .map(|(p, uv)| vertex(p, Vec4::ONE, uv)),
                );
            }
            ParticleGeometry::Petal { vertices, texture } => {
                petals.extend(
                    vertices
                        .into_iter()
                        .zip(PETAL_UVS)
                        .map(|(p, uv)| vertex(p, Vec4::ONE, uv).with_texture(texture)),
                );
            }
        }
    }

    geometry.push(rain, DrawKind::Rain, TextureSet::default());
    if !snow.is_empty() {
        let address = match weather.snow_address {
            SnowAddress::Wrap => Address::Wrap,
            SnowAddress::Clamp => Address::Clamp,
            SnowAddress::Border => Address::Border,
        };
        let mut binding = TextureSet::single(texture(&weather.snow_texture), address);
        binding.border = colour(weather.snow_border.0);
        geometry.push(snow, DrawKind::Weather, binding);
    }
    if !petals.is_empty() {
        let textures = std::array::from_fn(|i| weather.petal_textures.get(i).and_then(|id| texture(id)));
        // All petal textures are bound together so translucent petals keep their spawn order.
        geometry.push(
            petals,
            DrawKind::Weather,
            TextureSet {
                textures,
                address: Address::Clamp,
                ..Default::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // WRN-070: the nine tiles start at ((c + i − 0.5)·w, (c + j − 0.5)·w) with c = floor(eye / w), i, j = 0.
    #[test]
    fn wrn_070_first_tile_starts_half_a_box_before_the_eye_box() {
        assert_eq!(first_tile(Vec3::new(5.0, 100.0, 15.0), 10.0), [-5.0, 5.0]);
        assert_eq!(first_tile(Vec3::new(-0.5, 0.0, -10.0), 10.0), [-15.0, -15.0]);
        assert_eq!(first_tile(Vec3::new(0.0, -7.0, 9.999), 4.0), [-2.0, 6.0]);
        // Only x and z select the tile; y is already a world height.
        assert_eq!(
            first_tile(Vec3::new(3.0, -50.0, 3.0), 2.5),
            first_tile(Vec3::new(3.0, 50.0, 3.0), 2.5)
        );
    }
}
