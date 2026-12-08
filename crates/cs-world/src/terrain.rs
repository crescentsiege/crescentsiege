//! Height-field triangulation and CPU terrain queries (TER-003, TER-030 to TER-037).

use cs_formats::terrain::{self, decode_normal};
pub use cs_profile::terrain::TerrainSettings;
use glam::{DVec2, DVec3, Vec2, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Corner {
    A = 0,
    B = 1,
    C = 2,
    D = 3,
}

impl Corner {
    /// Offset of the corner from the cell's minimum x and z sample indices.
    pub const fn offset(self) -> [usize; 2] {
        match self {
            Self::A => [0, 0],
            Self::B => [1, 0],
            Self::C => [0, 1],
            Self::D => [1, 1],
        }
    }
}

/// The two upward-facing TER-003 triangles by cell parity.
pub const fn cell_triangles(i: usize, j: usize) -> [[Corner; 3]; 2] {
    use Corner::*;
    if odd_cell(i, j) {
        [[A, C, B], [D, B, C]]
    } else {
        [[A, C, D], [A, D, B]]
    }
}

const fn odd_cell(i: usize, j: usize) -> bool {
    (i ^ j) & 1 != 0
}

/// Validated terrain and its stored or generated sample normals.
#[derive(Debug)]
pub struct Terrain {
    asset: terrain::Terrain,
    normals: Vec<[f32; 3]>,
    origin: DVec2,
    cell_size: f64,
    cells: usize,
    settings: TerrainSettings,
}

impl Terrain {
    pub fn new(asset: terrain::Terrain, settings: TerrainSettings) -> Result<Self, terrain::Error> {
        asset.check()?;
        let mut terrain = Self {
            cells: asset.header.samples_per_side as usize - 1,
            cell_size: f64::from(asset.header.cell_size),
            origin: DVec2::from_array(asset.header.origin.map(f64::from)),
            asset,
            normals: Vec::new(),
            settings,
        };
        terrain.normals = match &terrain.asset.normals {
            Some(normals) => normals.iter().copied().map(decode_normal).collect(),
            None => terrain.generate_normals(),
        };
        Ok(terrain)
    }

    pub fn asset(&self) -> &terrain::Terrain {
        &self.asset
    }

    pub fn sample_normals(&self) -> &[[f32; 3]] {
        &self.normals
    }

    /// TER-031. World coordinates use x and z, in that order.
    pub fn height_at(&self, xz: Vec2) -> Option<f32> {
        let (i, j, point) = self.cell_at(self.grid(xz))?;
        let triangle = self.surface_at(i, j, point)?;
        Some(triangle.height(point) as f32)
    }

    /// TER-032. Off-sample normals retain the magnitude of the world-space cross product.
    pub fn normal_at(&self, xz: Vec2) -> Option<DVec3> {
        let grid = self.grid(xz);
        let edge = self.edge_distance(grid)?;
        if edge <= self.settings.edge_flat {
            return Some(DVec3::Y);
        }
        if grid == grid.floor() {
            let normal = self.normals.get(self.index(grid.x as usize, grid.y as usize))?;
            return Some(DVec3::from_array(normal.map(f64::from)));
        }
        let (i, j, point) = self.cell_at(grid)?;
        Some(self.surface_at(i, j, point)?.normal(self.cell_size))
    }

    /// TER-033. The configured distance is inclusive on every edge.
    pub fn is_inside(&self, xz: Vec2) -> bool {
        self.grid_inside(self.grid(xz))
    }

    /// TER-033 and TER-034. The caller supplies the ground type under the destination and GM status.
    pub fn allows_move(&self, from: Vec2, to: Vec2, next_ground_is_terrain: bool, is_gm: bool) -> bool {
        if !self.is_inside(to) || !from.is_finite() {
            return false;
        }
        if is_gm || !next_ground_is_terrain {
            return true;
        }
        let Some(normal) = self.normal_at(from) else {
            return true;
        };
        let unit = normal.normalize_or_zero();
        let uphill_test = DVec2::new(unit.x, unit.z);
        uphill_test.length() <= self.settings.max_slope
            || uphill_test.dot(to.as_dvec2() - from.as_dvec2()) > 0.0
    }

    /// TER-035. Raises the camera eye for the supplied near-plane distance.
    pub fn constrain_camera(&self, mut eye: Vec3, near: f32) -> Vec3 {
        if let Some(height) = self.height_at(xz(eye)) {
            eye.y = eye.y.max(height + near);
        }
        eye
    }

    /// TER-036. Returns a terrain intersection or the camera-centred box intersection.
    /// A non-finite or zero direction gives no intersection.
    pub fn pick(&self, camera: Vec3, direction: Vec3) -> Option<DVec3> {
        let direction = direction.as_dvec3().try_normalize()?;
        if !camera.is_finite() {
            return None;
        }

        let grid = self.grid(xz(camera));
        let planar = DVec2::new(direction.x, direction.z);
        let mut step = 0.0;
        loop {
            let point = grid + planar * step;
            if !self.grid_inside(point) {
                break;
            }
            let (i, j) = (point.x as usize, point.y as usize);
            if let Some(t) = self.pick_neighbours(
                grid,
                f64::from(camera.y),
                direction,
                i.min(self.cells - 1),
                j.min(self.cells - 1),
            ) {
                return Some(camera.as_dvec3() + direction * (self.cell_size * t));
            }
            // Testing the same nine cells again cannot change the result. Jump to the next
            // integer march step whose horizontal projection can be in a different cell.
            let next = next_step(grid.x, planar.x, i).min(next_step(grid.y, planar.y, j));
            if !next.is_finite() {
                break;
            }
            step = next.max(step + 1.0).max(step.next_up());
        }

        let half = self.settings.pick_box / 2.0;
        Some(camera.as_dvec3() + direction * (half / direction.abs().max_element()))
    }

    /// TER-037. The crossing test uses both endpoints and the returned xz is the starting xz.
    pub fn projectile_hit(&self, position: Vec3, velocity: Vec3, elapsed: f32) -> Option<Vec3> {
        if !position.is_finite() {
            return None;
        }
        let ground = self.height_at(xz(position))?;
        let next = position + velocity * elapsed;
        if position.y <= ground || self.height_at(xz(next)).is_some_and(|height| next.y <= height) {
            Some(Vec3::new(position.x, ground + 0.1, position.z))
        } else {
            None
        }
    }

    fn grid(&self, xz: Vec2) -> DVec2 {
        (xz.as_dvec2() - self.origin) / self.cell_size
    }

    fn edge_distance(&self, grid: DVec2) -> Option<f64> {
        let side = self.cells as f64;
        if !grid.is_finite() || grid.min_element() < 0.0 || grid.max_element() > side {
            return None;
        }
        Some(grid.min_element().min(side - grid.max_element()) * self.cell_size)
    }

    fn grid_inside(&self, grid: DVec2) -> bool {
        let margin = self.settings.edge_margin.unwrap_or(self.cell_size);
        self.edge_distance(grid)
            .is_some_and(|distance| distance >= margin)
    }

    fn cell_at(&self, grid: DVec2) -> Option<(usize, usize, DVec2)> {
        if !grid.is_finite() || grid.min_element() < 0.0 || grid.max_element() >= self.cells as f64 {
            return None;
        }
        let lower = grid.floor();
        Some((lower.x as usize, lower.y as usize, grid - lower))
    }

    fn index(&self, i: usize, j: usize) -> usize {
        j * (self.cells + 1) + i
    }

    fn points(&self, i: usize, j: usize) -> Option<[DVec3; 4]> {
        let point = |x, z| {
            let height = self.asset.heights.get(self.index(i + x, j + z))?;
            Some(DVec3::new(x as f64, f64::from(*height), z as f64))
        };
        Some([point(0, 0)?, point(1, 0)?, point(0, 1)?, point(1, 1)?])
    }

    fn surface_at(&self, i: usize, j: usize, point: DVec2) -> Option<Triangle> {
        let [first, second] = cell_triangles(i, j);
        let first_side = if odd_cell(i, j) {
            point.x + point.y <= 1.0
        } else {
            point.x <= point.y
        };
        Triangle::new(&self.points(i, j)?, if first_side { first } else { second })
    }

    fn generate_normals(&self) -> Vec<[f32; 3]> {
        let mut sum = vec![DVec3::ZERO; self.asset.heights.len()];
        for j in 0..self.cells {
            for i in 0..self.cells {
                let Some(points) = self.points(i, j) else {
                    continue;
                };
                for corners in cell_triangles(i, j) {
                    let Some(triangle) = Triangle::new(&points, corners) else {
                        continue;
                    };
                    let unit = triangle.normal(self.cell_size).normalize();
                    for corner in corners {
                        let [x, z] = corner.offset();
                        if let Some(normal) = sum.get_mut(self.index(i + x, j + z)) {
                            *normal += unit;
                        }
                    }
                }
            }
        }
        let side = self.cells + 1;
        sum.into_iter()
            .enumerate()
            .map(|(index, normal)| {
                let (i, j) = (index % side, index / side);
                if i == 0 || j == 0 || i == self.cells || j == self.cells {
                    Vec3::Y.to_array()
                } else {
                    normal.normalize().as_vec3().to_array()
                }
            })
            .collect()
    }

    fn pick_neighbours(&self, grid: DVec2, y: f64, direction: DVec3, i: usize, j: usize) -> Option<f64> {
        let mut hit: Option<f64> = None;
        for row in j.saturating_sub(1)..=(j + 1).min(self.cells - 1) {
            for col in i.saturating_sub(1)..=(i + 1).min(self.cells - 1) {
                let points = self.points(col, row)?;
                let ray = DVec3::new(grid.x - col as f64, y, grid.y - row as f64);
                let step = DVec3::new(direction.x, direction.y * self.cell_size, direction.z);
                for corners in cell_triangles(col, row) {
                    if let Some(t) = Triangle::new(&points, corners)?.intersect(ray, step) {
                        hit = Some(hit.map_or(t, |current| current.min(t)));
                    }
                }
            }
        }
        hit
    }
}

fn xz(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

fn next_step(origin: f64, direction: f64, cell: usize) -> f64 {
    if direction > 0.0 {
        (((cell + 1) as f64 - origin) / direction).ceil()
    } else if direction < 0.0 {
        (((cell as f64 - origin) / direction).floor() + 1.0)
            .max((((cell as f64).next_down() - origin) / direction).ceil())
    } else {
        f64::INFINITY
    }
}

#[derive(Clone, Copy)]
struct Triangle {
    a: DVec3,
    b: DVec3,
    c: DVec3,
    normal: DVec3,
}

impl Triangle {
    fn new(points: &[DVec3; 4], [a, b, c]: [Corner; 3]) -> Option<Self> {
        let a = *points.get(a as usize)?;
        let b = *points.get(b as usize)?;
        let c = *points.get(c as usize)?;
        let normal = (b - a).cross(c - a);
        Some(Self { a, b, c, normal })
    }

    fn height(self, point: DVec2) -> f64 {
        // Barycentric weights come from the unit-size projected triangle.
        let (a, b, c) = self.weights(point);
        a * self.a.y + b * self.b.y + c * self.c.y
    }

    fn normal(self, cell_size: f64) -> DVec3 {
        self.normal * DVec3::new(cell_size, cell_size * cell_size, cell_size)
    }

    fn weights(self, point: DVec2) -> (f64, f64, f64) {
        let [a, b, c] = [self.a, self.b, self.c].map(|p| DVec2::new(p.x, p.z));
        let ab = b - a;
        let ac = c - a;
        let ap = point - a;
        let signed_area = ab.perp_dot(ac);
        let wb = ap.perp_dot(ac) / signed_area;
        let wc = ab.perp_dot(ap) / signed_area;
        (1.0 - wb - wc, wb, wc)
    }

    fn intersect(self, ray: DVec3, step: DVec3) -> Option<f64> {
        let rate = self.normal.dot(step);
        if rate == 0.0 {
            return None;
        }
        let t = self.normal.dot(self.a - ray) / rate;
        if !t.is_finite() || t < 0.0 {
            return None;
        }
        let point = ray + step * t;
        let (a, b, c) = self.weights(DVec2::new(point.x, point.z));
        (a >= 0.0 && b >= 0.0 && c >= 0.0).then_some(t)
    }
}
