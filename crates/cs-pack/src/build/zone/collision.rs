use std::collections::BTreeMap;

use cs_formats::{
    mesh::{Indices, collision::CollisionKind},
    shape::{Matrix, ShapeAsset},
    zone::{CellType, Face, GridLists, Header},
};
use serde::Deserialize;

use crate::files::Result;

use super::cell_type;

const MAX_FACES: usize = 1_048_576;
const MAX_LIST: usize = 65_535;
const MAX_INDICES: usize = 16_777_216;

type Triangle = [[f64; 3]; 3];

pub(super) fn shape_faces(shape: &ShapeAsset) -> Result<Vec<Triangle>> {
    let root = shape.bind_transform().matrix()?;
    let mut faces = Vec::new();
    for kind in [CollisionKind::Solid, CollisionKind::Climb] {
        let Some(node) = shape.collision(kind) else {
            continue;
        };
        let mesh = shape.collision_mesh(node.mesh).ok_or("missing collision mesh")?;
        let local = node.local_matrix();
        for primitive in &mesh.geometry.primitives {
            let transform =
                |point: [f32; 3]| root.transform_point(local.transform_point(point.map(f64::from)));
            let triangle_count = match &primitive.indices {
                Indices::None => primitive.positions.len(),
                Indices::U16(indices) => indices.len(),
                Indices::U32(indices) => indices.len(),
            } / 3;
            check_face_count(faces.len() + triangle_count)?;
            if primitive.indices == Indices::None {
                for &[a, b, c] in primitive.positions.as_chunks::<3>().0 {
                    faces.push([a, b, c].map(transform));
                }
            } else {
                for indices in primitive.indices.to_u32().as_chunks::<3>().0 {
                    let vertex = |index| {
                        primitive
                            .positions
                            .get(index as usize)
                            .copied()
                            .map(transform)
                            .ok_or("collision mesh index is out of range")
                    };
                    let &[a, b, c] = indices;
                    faces.push([vertex(a)?, vertex(b)?, vertex(c)?]);
                }
            }
        }
    }
    Ok(faces)
}

pub(super) fn place(triangles: &[Triangle], matrix: Matrix, faces: &mut Vec<Face>) -> Result<()> {
    check_face_count(faces.len() + triangles.len())?;
    faces.extend(triangles.iter().map(|triangle| Face {
        vertices: triangle.map(|p| matrix.transform_point(p).map(|v| v as f32)),
        wall: false,
        arrival: false,
    }));
    Ok(())
}

fn check_face_count(count: usize) -> Result<()> {
    if count > MAX_FACES {
        return Err(format!("collision face count {count} exceeds {MAX_FACES}").into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wall {
    points: Vec<[f32; 2]>,
    facing: Facing,
    #[serde(default)]
    arrival: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Facing {
    Left,
    Right,
}

impl Wall {
    pub(super) fn extrude(self, top: f32, faces: &mut Vec<Face>, arrival: &mut Vec<Face>) -> Result<()> {
        if self.points.len() < 2 || !self.points.iter().flatten().all(|v| v.is_finite()) {
            return Err("points must contain at least two finite x-z coordinates".into());
        }
        let count = (self.points.len() - 1) * 2;
        check_face_count(faces.len() + count)?;
        if self.arrival {
            check_face_count(arrival.len() + count)?;
        }
        for &[[ax, az], [bx, bz]] in self.points.array_windows::<2>() {
            if [ax, az] == [bx, bz] {
                return Err("adjacent wall points must be distinct".into());
            }
            let a = [ax, -top, az];
            let b = [bx, -top, bz];
            let c = [ax, top, az];
            let d = [bx, top, bz];
            for mut vertices in [[a, b, c], [b, d, c]] {
                // Along +x this winding has normal +z, to the right with +y up.
                if matches!(self.facing, Facing::Left) {
                    vertices.swap(1, 2);
                }
                faces.push(Face {
                    vertices,
                    wall: true,
                    arrival: false,
                });
                if self.arrival {
                    arrival.push(Face {
                        vertices,
                        wall: true,
                        arrival: true,
                    });
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct FaceLists {
    populated: BTreeMap<[u16; 2], Vec<u32>>,
    indices: usize,
}

impl FaceLists {
    fn add(&mut self, x: u16, z: u16, index: u32) -> Result<()> {
        let list = self.populated.entry([x, z]).or_default();
        if list.len() == MAX_LIST || self.indices == MAX_INDICES {
            return Err("sub-cell face indices exceed the zone limit".into());
        }
        list.push(index);
        self.indices += 1;
        Ok(())
    }

    pub(super) fn finish(self, header: &Header, types: &[CellType]) -> Result<GridLists> {
        let k = u16::from(header.sub_cells_per_cell);
        let indices = types
            .iter()
            .enumerate()
            .filter(|&(_, &kind)| kind != CellType::Absent)
            .flat_map(|(i, _)| {
                let nx = usize::from(header.cells_x);
                let (x, z) = ((i % nx) as u16 * k, (i / nx) as u16 * k);
                (z..z + k).flat_map(move |j| (x..x + k).map(move |i| [i, j]))
            });
        Ok(GridLists::from_lists(
            types,
            header.sub_cells_per_cell,
            indices.map(|key| self.populated.get(&key).map(Vec::as_slice).unwrap_or_default()),
        )?)
    }
}

pub(super) fn grid_bytes(
    types: &[CellType],
    k: u8,
    lists: &FaceLists,
    arrival: &FaceLists,
    has_arrival: bool,
) -> u64 {
    let active = types.iter().filter(|&&kind| kind != CellType::Absent).count() as u64;
    let grids = 1 + u64::from(has_arrival);
    types.len().next_multiple_of(4) as u64
        + 4 * (grids * active * u64::from(k).pow(2) + (lists.indices + arrival.indices) as u64)
}

pub(super) fn index_faces(faces: &[Face], header: &Header, types: &mut [CellType]) -> Result<FaceLists> {
    let k = u16::from(header.sub_cells_per_cell);
    let [gx, gz] = header.grid_origin.map(f64::from);
    let side = f64::from(header.sub_cell_size);
    let (columns, rows) = (header.cells_x * k, header.cells_z * k);
    let mut lists = FaceLists::default();
    for (index, face) in faces.iter().enumerate() {
        if !face.vertices.iter().flatten().all(|v| v.is_finite()) {
            return Err(format!("face {index} has non-finite world coordinates").into());
        }
        let triangle = face
            .vertices
            .map(|[x, _, z]| [f64::from(x) - gx, f64::from(z) - gz]);
        for [x, z] in projected_cells(triangle, side, columns, rows) {
            lists.add(x, z, index as u32)?;
            *cell_type(header, types, [x / k, z / k])? = CellType::Normal;
        }
    }
    Ok(lists)
}

/// Enumerate the closed cells touched by a face's x-z projection in grid-local metres.
pub(in crate::build) fn projected_cells(
    triangle: [[f64; 2]; 3],
    side: f64,
    columns: u16,
    rows: u16,
) -> impl Iterator<Item = [u16; 2]> {
    let [x_min, x_max] = extent(triangle.map(|[x, _]| x));
    let [z_min, z_max] = extent(triangle.map(|[_, z]| z));
    let rows = if x_max < 0.0 || x_min > f64::from(columns) * side {
        0..0
    } else {
        cells(z_min / side, z_max / side, rows)
    };
    rows.flat_map(move |z| {
        // The triangle clipped to a closed row strip is convex, so its x interval
        // covers exactly the columns it intersects, even for a line or point.
        let [x_min, x_max] = row_extent(triangle, f64::from(z) * side, f64::from(z + 1) * side);
        cells(x_min / side, x_max / side, columns).map(move |x| [x, z])
    })
}

fn cells(min: f64, max: f64, count: u16) -> std::ops::Range<u16> {
    let limit = f64::from(count);
    // A projection touching an exact edge belongs to both adjacent closed squares.
    let start = (min.ceil() - 1.0).clamp(0.0, limit) as u16;
    let end = (max.floor() + 1.0).clamp(0.0, limit) as u16;
    start..end
}

fn extent(values: impl IntoIterator<Item = f64>) -> [f64; 2] {
    values
        .into_iter()
        .fold([f64::INFINITY, f64::NEG_INFINITY], |[min, max], v| {
            [min.min(v), max.max(v)]
        })
}

fn row_extent(points: [[f64; 2]; 3], low: f64, high: f64) -> [f64; 2] {
    let vertices = points
        .into_iter()
        .filter_map(|[x, z]| (low..=high).contains(&z).then_some(x));
    let [a, b, c] = points;
    let crossings = [[a, b], [b, c], [c, a]]
        .into_iter()
        .flat_map(|[[ax, az], [bx, bz]]| {
            // Divide after summing the weighted endpoints to preserve exact grid-corner
            // intersections when the slope itself does not have a binary representation.
            [low, high]
                .into_iter()
                .filter(move |&z| az.min(bz) < z && z < az.max(bz))
                .map(move |z| (ax * (bz - z) + bx * (z - az)) / (bz - az))
        });
    extent(vertices.chain(crossings))
}
