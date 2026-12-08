pub(super) mod collision;
mod records;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use cs_formats::{
    shape::Transform,
    terrain,
    zone::{Arrival, CellType, Face, Grid, Header, Object, Zone},
};
use cs_pack_core::{AssetId, AssetKind};
use serde::Deserialize;

use super::Input;
use crate::files::{Context, Result};

pub(super) const SOURCE_SUFFIX: &str = ".zone.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    terrain: AssetId,
    ray_top: f32,
    #[serde(default)]
    grid: GridSource,
    #[serde(default)]
    objects: Vec<records::Placement>,
    #[serde(default)]
    walls: Vec<collision::Wall>,
    #[serde(default)]
    areas: Vec<records::Area>,
    #[serde(default)]
    sound_sets: Vec<records::SoundSet>,
    #[serde(default)]
    sound_areas: Vec<records::SoundArea>,
    #[serde(default)]
    lights: Vec<records::Light>,
    #[serde(default)]
    flags: Vec<records::Flag>,
    #[serde(default)]
    birds: Vec<records::Bird>,
    #[serde(default)]
    object_effects: Vec<records::Effect>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GridSource {
    origin: Option<[f32; 2]>,
    sub_cell_size: Option<f32>,
    sub_cells_per_cell: Option<u8>,
    cells: Option<[u16; 2]>,
    #[serde(default)]
    no_camera: Vec<[u16; 2]>,
}

pub(super) fn build(
    data: &[u8],
    inputs: &BTreeMap<AssetId, Input>,
    compiled: &BTreeMap<AssetId, Vec<u8>>,
    max_bytes: u64,
) -> Result<Vec<u8>> {
    let source: Source = toml::from_slice(data)?;
    let assets = Assets { inputs, compiled };
    let terrain = assets.get(&source.terrain, AssetKind::Terrain, terrain::read)?;
    source.build(terrain.header, assets, max_bytes)
}

pub(super) struct Assets<'a> {
    pub(super) inputs: &'a BTreeMap<AssetId, Input>,
    pub(super) compiled: &'a BTreeMap<AssetId, Vec<u8>>,
}

impl Assets<'_> {
    pub(super) fn get<T, E: std::fmt::Display>(
        &self,
        id: &AssetId,
        kind: AssetKind,
        decode: impl FnOnce(&[u8]) -> std::result::Result<T, E>,
    ) -> Result<T> {
        let input = self
            .inputs
            .get(id)
            .ok_or_else(|| format!("{id}: expected a local {kind} asset"))?;
        if input.kind.asset_kind != kind {
            return Err(format!("{id}: expected {kind}, found {}", input.kind.asset_kind).into());
        }
        let data = self
            .compiled
            .get(id)
            .ok_or_else(|| format!("{id}: missing compiled data"))?;
        decode(data).at(&input.path)
    }
}

impl GridSource {
    fn header(&self, terrain: terrain::Header, terrain_id: String, ray_top: f32) -> Result<Header> {
        if !ray_top.is_finite() || ray_top <= 0.0 {
            return Err("ray_top must be finite and positive".into());
        }
        let grid_origin = self.origin.unwrap_or(terrain.origin);
        let sub_cell_size = self.sub_cell_size.unwrap_or(4.0);
        let sub_cells_per_cell = self.sub_cells_per_cell.unwrap_or(4);
        if !grid_origin.into_iter().all(f32::is_finite)
            || !(0.5..=64.0).contains(&sub_cell_size)
            || !(1..=16).contains(&sub_cells_per_cell)
        {
            return Err(
                "grid requires finite origin, sub_cell_size in 0.5..=64 and sub_cells_per_cell in 1..=16"
                    .into(),
            );
        }
        let extent = f64::from(terrain.samples_per_side - 1) * f64::from(terrain.cell_size);
        let [x, z] = terrain.origin.map(|v| f64::from(v) + extent);
        let map_max = [x as f32, z as f32];
        if !map_max.into_iter().all(f32::is_finite) {
            return Err("terrain bounds exceed finite world coordinates".into());
        }
        let [gx, gz] = grid_origin;
        let main_size = f64::from(sub_cell_size) * f64::from(sub_cells_per_cell);
        let [cells_x, cells_z] = self
            .cells
            .unwrap_or_else(|| [x - f64::from(gx), z - f64::from(gz)].map(|v| (v / main_size).ceil() as u16));
        if !(1..=1024).contains(&cells_x) || !(1..=1024).contains(&cells_z) {
            return Err("grid.cells must be in 1..=1024 on both axes".into());
        }
        Ok(Header {
            grid_origin,
            sub_cell_size,
            sub_cells_per_cell,
            cells_x,
            cells_z,
            map_min: terrain.origin,
            map_max,
            ray_top,
            terrain: terrain_id,
        })
    }
}

impl Source {
    fn build(self, terrain: terrain::Header, assets: Assets<'_>, max_bytes: u64) -> Result<Vec<u8>> {
        let header = self
            .grid
            .header(terrain, self.terrain.to_string(), self.ray_top)?;
        let mut cell_types =
            vec![CellType::Absent; usize::from(header.cells_x) * usize::from(header.cells_z)];
        let mut faces = Vec::new();
        let (shapes, objects) = placements(self.objects, &header, &mut cell_types, &assets, &mut faces)?;

        let mut arrival_faces = Vec::new();
        for (i, wall) in self.walls.into_iter().enumerate() {
            wall.extrude(header.ray_top, &mut faces, &mut arrival_faces)
                .context(format_args!("walls[{i}]"))?;
        }

        let lists = collision::index_faces(&faces, &header, &mut cell_types)?;
        let arrival_lists = collision::index_faces(&arrival_faces, &header, &mut cell_types)?;
        for cell in self.grid.no_camera {
            *cell_type(&header, &mut cell_types, cell)? = CellType::NoCamera;
        }
        // Empty lists still need four bytes per active sub-cell in each grid.
        let grid_bytes = collision::grid_bytes(
            &cell_types,
            header.sub_cells_per_cell,
            &lists,
            &arrival_lists,
            !arrival_faces.is_empty(),
        );
        let face_bytes = 40 * (faces.len() + arrival_faces.len()) as u64;
        if grid_bytes + face_bytes > max_bytes {
            return Err("collision grids and faces exceed the configured asset byte limit".into());
        }
        let lists = lists.finish(&header, &cell_types)?;
        let arrival = if arrival_faces.is_empty() {
            None
        } else {
            Some(Arrival {
                faces: arrival_faces,
                lists: arrival_lists.finish(&header, &cell_types)?,
            })
        };

        let mut object_effects: Vec<_> = self
            .object_effects
            .into_iter()
            .map(cs_formats::zone::ObjectEffect::from)
            .collect();
        object_effects.sort_by_key(|effect| effect.object);
        Ok(Zone {
            header,
            shapes,
            objects,
            object_effects,
            grid: Grid { cell_types, lists },
            faces,
            arrival,
            areas: self.areas.into_iter().map(Into::into).collect(),
            sound_sets: self.sound_sets.into_iter().map(Into::into).collect(),
            sound_areas: self.sound_areas.into_iter().map(Into::into).collect(),
            lights: self.lights.into_iter().map(Into::into).collect(),
            flags: self.flags.into_iter().map(Into::into).collect(),
            birds: self.birds.into_iter().map(Into::into).collect(),
        }
        .to_bytes()?)
    }
}

fn placements(
    placements: Vec<records::Placement>,
    header: &Header,
    types: &mut [CellType],
    assets: &Assets<'_>,
    faces: &mut Vec<Face>,
) -> Result<(Vec<String>, Vec<Object>)> {
    if placements.len() > 65_535 {
        return Err("objects exceeds the zone limit of 65535".into());
    }
    let mut shapes = Vec::new();
    let mut names = BTreeMap::new();
    let mut meshes = Vec::new();
    let mut objects = Vec::new();
    for (i, placed) in placements.into_iter().enumerate() {
        let index = match names.get(&placed.shape) {
            Some(&index) => index,
            None => {
                let id = &placed.shape;
                let shape = assets.get(id, AssetKind::Mesh, cs_formats::shape::ShapeAsset::from_slice)?;
                let mesh = collision::shape_faces(&shape).context(id)?;
                let index = shapes.len();
                meshes.push(mesh);
                shapes.push(id.to_string());
                names.insert(id.clone(), index);
                index
            }
        };
        let [x, _, z] = placed.position;
        let home_cell = header
            .main_cell([x, z])
            .ok_or_else(|| format!("objects[{i}].position is outside the grid"))?;
        *cell_type(header, types, home_cell)? = CellType::Normal;
        let object = placed.object(index as u32, home_cell);
        let placement = Transform {
            translation: object.position,
            rotation: unit_quaternion(object.rotation).context(format_args!("objects[{i}].rotation"))?,
            scale: object.scale,
        }
        .matrix()
        .context(format_args!("objects[{i}]"))?;
        if !object.scale.into_iter().all(|v| v > 0.0) {
            return Err(format!("objects[{i}].scale must be positive").into());
        }
        let triangles = meshes.get(index).ok_or("missing collision triangles")?;
        collision::place(triangles, placement, faces).context(format_args!("objects[{i}]"))?;
        objects.push(object);
    }
    Ok((shapes, objects))
}

fn cell_type<'a>(header: &Header, types: &'a mut [CellType], cell: [u16; 2]) -> Result<&'a mut CellType> {
    header
        .cell_index(cell)
        .and_then(|index| types.get_mut(index))
        .ok_or_else(|| format!("main cell {cell:?} is outside the grid").into())
}

fn unit_quaternion(rotation: [f32; 4]) -> Result<[f32; 4]> {
    let q = rotation.map(f64::from);
    let norm = q.into_iter().map(|v| v * v).sum::<f64>().sqrt();
    if !norm.is_finite() || (norm - 1.0).abs() > 1e-3 {
        return Err("expected a unit quaternion (within 0.001)".into());
    }
    Ok(q.map(|v| (v / norm) as f32))
}
