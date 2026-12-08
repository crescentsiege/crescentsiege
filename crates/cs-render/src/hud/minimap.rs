//! Minimap primitives in physical screen pixels (HUD-153 to HUD-155).

use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

pub fn picture(asset: &str, rect: [f32; 4], uv: [f32; 4], alpha: u8, filter: UiFilter) -> UiQuad {
    UiQuad {
        texture: UiTexture::MappedAsset {
            id: asset.into(),
            angle: 0.0,
        },
        rect,
        uv,
        colour: u32::from_be_bytes([alpha, 255, 255, 255]),
        filter,
    }
}

pub fn dot(list: &mut UiDrawList, point: [f32; 2], size: f32, border: f32, colour: u32, border_colour: u32) {
    for (side, colour) in [(border, border_colour | 0xff000000), (size, colour | 0xff000000)] {
        list.quads.push(UiQuad {
            texture: UiTexture::Solid,
            rect: square(point, side * 0.5),
            uv: [0.0, 0.0, 1.0, 1.0],
            colour,
            filter: UiFilter::Point,
        });
    }
}

/// Heading zero faces positive world Z, which is down in the map picture.
pub fn arrow_vertices([x, y]: [f32; 2], size: f32, heading: f32) -> [[f32; 2]; 4] {
    let (sin, cos) = heading.sin_cos();
    [[0.0, -size], [0.0, size * 0.5], [-size, size], [size, size]]
        .map(|[u, v]| [x - cos * u - sin * v, y + sin * u - cos * v])
}

pub fn arrow(
    list: &mut UiDrawList,
    point: [f32; 2],
    size: f32,
    heading: f32,
    colour: u32,
    texture: Option<&str>,
) {
    if let Some(id) = texture {
        list.quads.push(UiQuad {
            texture: UiTexture::MappedAsset {
                id: id.into(),
                angle: std::f32::consts::PI - heading,
            },
            rect: square(point, size),
            uv: [0.0, 0.0, 1.0, 1.0],
            colour: 0xffffffff,
            filter: UiFilter::Linear,
        });
        return;
    }
    let [tip, notch, left, right] = arrow_vertices(point, size, heading);
    for [[x0, y0], [x1, y1], [x2, y2]] in [[tip, notch, left], [tip, right, notch]] {
        list.quads.push(UiQuad {
            texture: UiTexture::SolidTriangle,
            rect: [x0, y0, x1, y1],
            uv: [x2, y2, 0.0, 0.0],
            colour: colour | 0xff000000,
            filter: UiFilter::Point,
        });
    }
}

fn square([x, y]: [f32; 2], half: f32) -> [f32; 4] {
    [x - half, y - half, x + half, y + half]
}
