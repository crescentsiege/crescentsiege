use cs_formats::terrain::{PATCH_CELLS, Terrain};
use cs_world::terrain::cell_triangles;

use super::{TerrainDetail, TerrainRenderSettings, WorldView};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Patch {
    pub x: u32,
    pub z: u32,
}

impl Patch {
    pub(super) fn first_cell(self) -> [u32; 2] {
        [self.x * PATCH_CELLS, self.z * PATCH_CELLS]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DetailLevel {
    One,
    Two,
    Three,
}

impl DetailLevel {
    pub(super) fn at(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct RefinedEdges {
    pub minus_x: bool,
    pub plus_x: bool,
    pub minus_z: bool,
    pub plus_z: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatchDetail {
    pub patch: Patch,
    pub level: DetailLevel,
    pub edges: RefinedEdges,
    pub light_map: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatchWindow {
    centre: [i64; 2],
    minimum: [i64; 2],
    maximum: [i64; 2],
    inner: u32,
    settings: TerrainRenderSettings,
}

impl PatchWindow {
    pub fn new(asset: &Terrain, view: WorldView, settings: TerrainRenderSettings) -> Self {
        let side = f64::from(asset.header.cell_size) * f64::from(PATCH_CELLS);
        let eye = view.camera().eye.as_dvec3();
        let [ox, oz] = asset.header.origin.map(f64::from);
        let patches = asset.header.samples_per_side.saturating_sub(1) / PATCH_CELLS;
        let last = i64::from(patches) - 1;
        let u = (eye.x - ox) / side;
        let v = (eye.z - oz) / side;
        // WRN-011 truncates the Z coordinate measured from the far edge before mirroring the row.
        let centre = [u as i64, last.saturating_sub((f64::from(patches) - v) as i64)];
        let radius = i64::from(settings.window);
        Self {
            centre,
            minimum: centre.map(|p| p.saturating_sub(radius).max(0)),
            maximum: centre.map(|p| p.saturating_add(radius).min(last)),
            inner: settings
                .fixed_detail
                .unwrap_or_else(|| ((3.0 * f64::from(view.camera().far) / 512.0).floor() as u32).max(2)),
            settings,
        }
    }

    pub fn centre(self) -> [i64; 2] {
        self.centre
    }

    pub fn patches(self) -> impl Iterator<Item = PatchDetail> {
        let [min_x, min_z] = self.minimum;
        let [max_x, max_z] = self.maximum;
        (min_z..=max_z).flat_map(move |z| {
            (min_x..=max_x).filter_map(move |x| {
                self.detail(Patch {
                    x: x as u32,
                    z: z as u32,
                })
            })
        })
    }

    pub fn detail(self, patch: Patch) -> Option<PatchDetail> {
        let (x, z) = (i64::from(patch.x), i64::from(patch.z));
        let level = self.level(x, z)?;
        let refine = |x, z| match level {
            DetailLevel::One => false,
            DetailLevel::Two => self.level(x, z) == Some(DetailLevel::One),
            DetailLevel::Three => self.level(x, z).is_some(),
        };
        let [cx, cz] = self.centre;
        Some(PatchDetail {
            patch,
            level,
            edges: RefinedEdges {
                minus_x: refine(x - 1, z),
                plus_x: refine(x + 1, z),
                minus_z: refine(x, z - 1),
                plus_z: refine(x, z + 1),
            },
            light_map: level == DetailLevel::One
                && self
                    .settings
                    .lightmap_radius
                    .is_none_or(|r| x.abs_diff(cx).max(z.abs_diff(cz)) <= u64::from(r)),
        })
    }

    pub(super) fn contains(self, x: i64, z: i64) -> bool {
        let [min_x, min_z] = self.minimum;
        let [max_x, max_z] = self.maximum;
        (min_x..=max_x).contains(&x) && (min_z..=max_z).contains(&z)
    }

    fn level(self, x: i64, z: i64) -> Option<DetailLevel> {
        if !self.contains(x, z) {
            return None;
        }
        let [cx, cz] = self.centre;
        let distance = (x.abs_diff(cx) as f64).hypot(z.abs_diff(cz) as f64) + 0.6;
        Some(
            if self.settings.detail == TerrainDetail::Full || distance.floor() <= f64::from(self.inner) {
                DetailLevel::One
            } else if distance.floor() <= f64::from(self.inner) + 3.0 {
                DetailLevel::Two
            } else {
                DetailLevel::Three
            },
        )
    }
}

pub(super) type Sample = [u32; 2];
pub(super) type Triangle = [Sample; 3];

/// WRN-014 uses TER-003. The even patch width preserves parity in patch-local coordinates.
pub(super) fn cell_mesh(cell: Sample) -> [Triangle; 2] {
    let [x, z] = cell;
    cell_triangles(x as usize, z as usize).map(|triangle| {
        triangle.map(|corner| {
            let [dx, dz] = corner.offset();
            [x + dx as u32, z + dz as u32]
        })
    })
}

/// Local patch sample coordinates. All fans are counter-clockwise from above.
pub(super) fn fans(level: DetailLevel, edges: RefinedEdges) -> Vec<Triangle> {
    let mut triangles = Vec::with_capacity(32);
    let (block, step) = match level {
        DetailLevel::One => return triangles,
        DetailLevel::Two => (4, 1),
        DetailLevel::Three => (PATCH_CELLS, PATCH_CELLS / 2),
    };
    for z in (0..PATCH_CELLS).step_by(block as usize) {
        for x in (0..PATCH_CELLS).step_by(block as usize) {
            let end_x = x + block;
            let end_z = z + block;
            let a = [x, z];
            let c = [x, end_z];
            let d = [end_x, end_z];
            let b = [end_x, z];
            let centre = [x + block / 2, z + block / 2];
            for (start, end, refine) in [
                (a, c, x == 0 && edges.minus_x),
                (c, d, end_z == PATCH_CELLS && edges.plus_z),
                (d, b, end_x == PATCH_CELLS && edges.plus_x),
                (b, a, z == 0 && edges.minus_z),
            ] {
                let stride = if refine { step } else { block };
                let point = |t| {
                    [
                        (start[0] * (block - t) + end[0] * t) / block,
                        (start[1] * (block - t) + end[1] * t) / block,
                    ]
                };
                for t in (0..block).step_by(stride as usize) {
                    triangles.push([centre, point(t), point(t + stride)]);
                }
            }
        }
    }
    triangles
}

#[cfg(test)]
mod tests {
    use cs_formats::terrain::{Cell, Header, LayerBlend, NO_TILE};
    use glam::Vec3;

    use super::*;
    use crate::shading::Camera;

    /// 97 samples per side: 12 × 12 patches of 8 m from the origin corner (0, 0).
    fn terrain() -> Terrain {
        let side = 97_u32;
        Terrain {
            header: Header {
                samples_per_side: side,
                cell_size: 1.0,
                origin: [0.0; 2],
                layer_blend: LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; (side * side) as usize],
            normals: None,
            cells: vec![
                Cell {
                    tiles: [NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                ((side - 1) * (side - 1)) as usize
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        }
    }

    fn window(x: f32, z: f32, far: f32, settings: TerrainRenderSettings) -> PatchWindow {
        let eye = Vec3::new(x, 50.0, z);
        let camera = Camera::perspective(eye, eye + Vec3::NEG_Y, Vec3::NEG_Z, 1.23, 1.0, 0.1, far).unwrap();
        PatchWindow::new(&terrain(), WorldView::new(camera), settings)
    }

    fn detail(window: PatchWindow, x: u32, z: u32) -> Option<PatchDetail> {
        window.detail(Patch { x, z })
    }

    fn edges(minus_x: bool, plus_x: bool, minus_z: bool, plus_z: bool) -> RefinedEdges {
        RefinedEdges {
            minus_x,
            plus_x,
            minus_z,
            plus_z,
        }
    }

    // WRN-011: column trunc(u), row P − 1 − trunc(P − v), centred even when outside the terrain.
    #[test]
    fn wrn_011_centre_patch_truncates_and_mirrors_the_row() {
        let settings = TerrainRenderSettings::default();
        for (x, z, centre) in [
            (20.0, 20.0, [2, 2]),
            (16.0, 16.0, [2, 1]),
            (16.0, 16.5, [2, 2]),
            (95.9, 95.9, [11, 11]),
            (-4.0, 100.0, [0, 11]),
            (-12.0, 104.0, [-1, 12]),
            (50.0, 0.0, [6, -1]),
        ] {
            assert_eq!(window(x, z, 200.0, settings).centre(), centre, "eye ({x}, {z})");
        }
        // W = 2 around the patch outside the corner: only the terrain's patches are considered.
        let outside = window(
            -12.0,
            104.0,
            200.0,
            TerrainRenderSettings {
                window: 2,
                ..settings
            },
        );
        let patches: Vec<_> = outside.patches().map(|p| [p.patch.x, p.patch.z]).collect();
        assert_eq!(patches, [[0, 10], [1, 10], [0, 11], [1, 11]]);
        // W = 2 inside: a 5 × 5 block, row by row; nothing beyond it.
        let inside = window(
            44.0,
            44.0,
            200.0,
            TerrainRenderSettings {
                window: 2,
                ..settings
            },
        );
        assert_eq!(inside.centre(), [5, 5]);
        assert_eq!(inside.patches().count(), 25);
        assert_eq!(
            inside.patches().next().map(|p| p.patch),
            Some(Patch { x: 3, z: 3 })
        );
        assert!(detail(inside, 8, 5).is_none() && detail(inside, 5, 2).is_none());
    }

    // WRN-010, WRN-012 and WRN-013 (with WRN-023's light-map radius) around the centre patch (5, 5).
    #[test]
    fn wrn_010_012_013_levels_and_refined_edges_follow_the_distance_rings() {
        use DetailLevel::*;
        let settings = TerrainRenderSettings {
            lightmap_radius: Some(1),
            ..Default::default()
        };
        // far 200: L = max(2, floor(600 / 512)) = 2.
        let near = window(44.0, 44.0, 200.0, settings);
        assert_eq!(near.centre(), [5, 5]);
        let level = |window, x, z| detail(window, x, z).map(|d| d.level);
        for (x, z, expected) in [
            (5, 5, One),
            (7, 5, One),    // floor(2 + 0.6) = 2
            (6, 6, One),    // floor(1.41 + 0.6) = 2
            (8, 5, Two),    // 3
            (7, 7, Two),    // floor(2.83 + 0.6) = 3
            (10, 5, Two),   // 5
            (11, 5, Three), // 6
            (0, 0, Three),
        ] {
            assert_eq!(level(near, x, z), Some(expected), "patch ({x}, {z})");
        }
        let at = |x, z| detail(near, x, z).unwrap();
        assert_eq!(at(5, 5).edges, RefinedEdges::default());
        assert_eq!(at(7, 5).edges, RefinedEdges::default());
        // Level 2 refines only towards level-1 neighbours.
        assert_eq!(at(8, 5).edges, edges(true, false, false, false));
        assert_eq!(at(5, 8).edges, edges(false, false, true, false));
        assert_eq!(at(10, 5).edges, RefinedEdges::default());
        // Level 3 refines towards every neighbour in the window; there is none past the terrain edge.
        assert_eq!(at(11, 5).edges, edges(true, false, true, true));
        assert_eq!(at(0, 0).edges, edges(false, true, false, true));
        // WRN-023: the light-map pass covers level-1 patches within the Chebyshev radius only.
        assert!(at(6, 6).light_map && at(5, 5).light_map);
        assert!(!at(7, 5).light_map && !at(8, 5).light_map);
        let every = window(44.0, 44.0, 200.0, TerrainRenderSettings::default());
        assert!(detail(every, 7, 5).unwrap().light_map);
        assert!(!detail(every, 8, 5).unwrap().light_map);

        // far 1024: L = 6. The height of the camera and its view direction do not matter.
        let far = window(44.0, 44.0, 1024.0, settings);
        assert_eq!(level(far, 8, 5), Some(One));
        assert_eq!(level(far, 11, 5), Some(One));
        assert_eq!(level(far, 0, 0), Some(Two));
        // A fixed L overrides the far plane.
        let fixed = window(
            44.0,
            44.0,
            1024.0,
            TerrainRenderSettings {
                fixed_detail: Some(0),
                ..settings
            },
        );
        assert_eq!(level(fixed, 5, 5), Some(One));
        assert_eq!(level(fixed, 6, 5), Some(Two));
        assert_eq!(level(fixed, 9, 5), Some(Three));

        // WRN-010: `full` draws every patch at level 1, with no refined edges.
        let full = window(
            44.0,
            44.0,
            200.0,
            TerrainRenderSettings {
                detail: TerrainDetail::Full,
                ..settings
            },
        );
        for patch in full.patches() {
            assert_eq!((patch.level, patch.edges), (One, RefinedEdges::default()));
        }
        assert_eq!(full.patches().count(), 144);
    }

    fn area_up(triangle: Triangle) -> i64 {
        let [a, b, c] = triangle.map(|[x, z]| [i64::from(x), i64::from(z)]);
        let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
        // The y component of u × v, twice the signed area; positive when counter-clockwise from above.
        u[1] * v[0] - u[0] * v[1]
    }

    fn edge_samples(triangles: &[Triangle], on_edge: impl Fn(Sample) -> bool) -> Vec<Sample> {
        let mut samples: Vec<_> = triangles
            .iter()
            .flatten()
            .copied()
            .filter(|&s| on_edge(s))
            .collect();
        samples.sort_unstable();
        samples.dedup();
        samples
    }

    // WRN-014: level 1 is the cells' own triangles; levels 2 and 3 are fans whose refined edges match.
    #[test]
    fn wrn_014_fans_and_cells_use_only_patch_samples() {
        use DetailLevel::*;
        let cells: Vec<Triangle> = (0..PATCH_CELLS)
            .flat_map(|z| (0..PATCH_CELLS).flat_map(move |x| cell_mesh([x, z])))
            .collect();
        assert!(fans(One, RefinedEdges::default()).is_empty());
        let all = edges(true, true, true, true);
        for (level, refined, count) in [
            (Two, RefinedEdges::default(), 16),
            (Two, edges(true, false, false, false), 22),
            (Two, all, 40),
            (Three, RefinedEdges::default(), 4),
            (Three, all, 8),
        ] {
            let fan = fans(level, refined);
            assert_eq!(fan.len(), count, "{level:?} {refined:?}");
            for triangle in &fan {
                assert!(area_up(*triangle) > 0, "{triangle:?} is not counter-clockwise");
                assert!(triangle.iter().flatten().all(|&v| v <= PATCH_CELLS));
            }
            // The fans cover the patch exactly once: 64 cells, each of twice-area 2.
            assert_eq!(fan.iter().map(|t| area_up(*t)).sum::<i64>(), 128);
        }
        assert_eq!(cells.len(), 128);
        assert!(cells.iter().all(|t| area_up(*t) > 0));
        assert_eq!(cells.iter().map(|t| area_up(*t)).sum::<i64>(), 128);

        // Shared edges match: refined level 2 uses every sample like level 1; refined level 3 like level 2.
        let minus_x = |[x, _]: Sample| x == 0;
        let every: Vec<Sample> = (0..=PATCH_CELLS).map(|z| [0, z]).collect();
        assert_eq!(edge_samples(&cells, minus_x), every);
        assert_eq!(
            edge_samples(&fans(Two, edges(true, false, false, false)), minus_x),
            every
        );
        let blocks = vec![[0, 0], [0, 4], [0, 8]];
        assert_eq!(edge_samples(&fans(Two, RefinedEdges::default()), minus_x), blocks);
        assert_eq!(
            edge_samples(&fans(Three, edges(true, false, false, false)), minus_x),
            blocks
        );
        assert_eq!(
            edge_samples(&fans(Three, RefinedEdges::default()), minus_x),
            [[0, 0], [0, 8]]
        );
    }
}
