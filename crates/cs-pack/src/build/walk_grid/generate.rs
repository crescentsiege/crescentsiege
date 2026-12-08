use cs_formats::{terrain, walk::Header, zone::Zone};
use cs_pack_core::{AssetId, AssetKind};
use cs_profile::Profile;
use cs_world::{
    assembly::map_collision,
    collision::CollisionSettings,
    terrain::{Terrain, TerrainSettings},
};
use glam::{DVec2, DVec3};

use crate::files::{Context, Result};

use super::{SOURCE_SUFFIX, source::Recipe};
use crate::build::zone::{Assets, collision::projected_cells};

pub(super) fn cells(
    recipe: &Recipe,
    source: &AssetId,
    assets: &Assets<'_>,
    profile: &Profile,
    max_bytes: u64,
) -> Result<(Header, Vec<u8>)> {
    let stem = source
        .as_str()
        .strip_suffix(SOURCE_SUFFIX)
        .ok_or("invalid walk recipe path")?;
    let zone_id = format!("{stem}.cszone").parse()?;
    let zone = assets.get(&zone_id, AssetKind::Zone, Zone::from_slice)?;
    let terrain_id = zone.header.terrain.parse().context(&zone_id)?;
    let terrain = assets.get(&terrain_id, AssetKind::Terrain, terrain::read)?;
    let side = f64::from(recipe.cell);
    let origin = DVec2::from_array(recipe.origin.map(f64::from));
    let far_edge = DVec2::from_array(terrain.header.origin.map(f64::from))
        + f64::from(terrain.header.samples_per_side - 1) * f64::from(terrain.header.cell_size);
    let dimensions = ((far_edge - origin) / side).ceil();
    let (header, count) = recipe.header(dimensions.x as u32, dimensions.y as u32, max_bytes)?;
    let terrain = Terrain::new(terrain, TerrainSettings::from_profile(profile)).context(terrain_id)?;
    let collision = map_collision(&zone);
    let settings = CollisionSettings::from_profile(profile)?;
    let mut ground_heights = Vec::with_capacity(count);
    for j in 0..header.rows {
        for i in 0..header.columns {
            let centre = origin + side * DVec2::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
            let point = centre.as_vec2();
            let ground = terrain.height_at(point).and_then(|terrain_y| {
                collision.ground_height(point, terrain_y, &settings, |_| Some(terrain_y))
            });
            // A zero displacement tests the slope threshold without a downhill exemption.
            // It also applies the terrain's inside check at the same point.
            let height = ground
                .filter(|ground| terrain.allows_move(point, point, !ground.on_object, false))
                .map_or(f32::NAN, |ground| ground.height);
            ground_heights.push(height);
        }
    }

    // Use the same projected coverage as the zone baker. Visit every FACE triangle,
    // including ones extending outside the authored collision GRID.
    let mut polygon = Vec::with_capacity(8);
    let mut clipped = Vec::with_capacity(8);
    for face in &zone.faces {
        let triangle = face
            .vertices
            .map(|[x, y, z]| DVec3::new(f64::from(x) - origin.x, f64::from(y), f64::from(z) - origin.y));
        let footprint = triangle.map(|p| [p.x, p.z]);
        let min_y = triangle.into_iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let max_y = triangle
            .into_iter()
            .map(|p| p.y)
            .fold(f64::NEG_INFINITY, f64::max);
        for [i, j] in projected_cells(footprint, side, header.columns as u16, header.rows as u16) {
            let Some(height) = header
                .cell_index([u32::from(i), u32::from(j)])
                .and_then(|index| ground_heights.get_mut(index))
                .filter(|height| height.is_finite())
            else {
                continue;
            };
            let floor = f64::from(*height);
            let ceiling = floor + 2.0;
            if max_y <= floor || min_y > ceiling {
                continue;
            }
            if floor < min_y && max_y <= ceiling
                || crosses_cell(triangle, [i, j], side, floor, ceiling, &mut polygon, &mut clipped)
            {
                *height = f32::NAN;
            }
        }
    }

    let cells = ground_heights
        .into_iter()
        .map(|height| u8::from(height.is_finite()))
        .collect();
    Ok((header, cells))
}

fn crosses_cell(
    triangle: [DVec3; 3],
    [i, j]: [u16; 2],
    side: f64,
    floor: f64,
    ceiling: f64,
    polygon: &mut Vec<DVec3>,
    clipped: &mut Vec<DVec3>,
) -> bool {
    let x = f64::from(i) * side;
    let z = f64::from(j) * side;
    polygon.clear();
    polygon.extend(triangle);
    // Clip the triangle to the cell square and headroom ceiling. Testing for any
    // remaining point strictly above the floor lets the supporting face be walked on.
    for (normal, limit) in [
        (DVec3::NEG_X, -x),
        (DVec3::X, x + side),
        (DVec3::NEG_Z, -z),
        (DVec3::Z, z + side),
        (DVec3::Y, ceiling),
    ] {
        let Some(mut previous) = polygon.last().copied() else {
            return false;
        };
        let distance = |vertex: DVec3| limit - vertex.dot(normal);
        let mut before = distance(previous);
        clipped.clear();
        for &current in polygon.iter() {
            let after = distance(current);
            if (before < 0.0 && after > 0.0) || (before > 0.0 && after < 0.0) {
                clipped.push((current * before - previous * after) / (before - after));
            }
            if after >= 0.0 {
                clipped.push(current);
            }
            previous = current;
            before = after;
        }
        std::mem::swap(polygon, clipped);
    }
    polygon.iter().any(|vertex| vertex.y > floor)
}
