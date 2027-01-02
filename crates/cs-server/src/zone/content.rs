use std::collections::BTreeMap;
use std::sync::Arc;

use cs_formats::{terrain, zone};
use cs_pack_core::{AssetId, AssetKind, Role};
use cs_profile::engine::{terrain::TerrainSettings, zone::ZONES};
use cs_storage::ZoneId;
use cs_world::collision::{
    CellKind, CollisionSettings, Face, FaceTest, Grid, MainCell, ZoneCollision, segment_hit,
};
use cs_world::terrain::Terrain;
use glam::{Vec2, Vec3};

use super::surfaces::{Pose, Surfaces, Triangle};
use crate::content::{ContentBundle, ContentError, ContentProblem, HostedZone, record_problem, zone_asset};

pub(crate) struct ZoneMap {
    pub(crate) server: HostedZone,
    pub(crate) terrain: Terrain,
    collision: ZoneCollision,
    collision_settings: CollisionSettings,
    // Kept for the zone simulation's gates, object events and areas (ZON-100).
    pub(crate) _zone: zone::Zone,
    /// ZON-105: the surfaces of the server file's spawns that name one.
    pub(crate) surfaces: super::surfaces::Surfaces,
}

impl ZoneMap {
    /// ZON-062 on the server: the client zone's areas, then the server file's `[[area]]` rows.
    pub(crate) fn areas(&self) -> super::areas::ZoneAreas<'_> {
        super::areas::ZoneAreas::new(&self._zone.areas, &self.server.data.areas)
    }

    /// ZON-102 tests the probe-height segment from `from` to `to` with a front-face test. A move
    /// down keeps the segment level at `from`'s height (Q-1843), so a step off a ledge does not cut
    /// down through the ledge's own top face; a climb keeps the rising segment.
    /// For an accepted height, the returned flag says whether it is within ground tolerance.
    pub(super) fn walkable(
        &self,
        from: [f32; 3],
        to: [f32; 3],
        height_tolerance: f32,
        fall_window_open: bool,
    ) -> Option<bool> {
        self.walkable_with(from, to, height_tolerance, fall_window_open, &[])
    }

    /// [`Self::walkable`] with the present walkable copies (ZON-105): a solid copy's faces are ground and block as
    /// the zone's own do; while a copy leans, a height between its two poses' ground is accepted within its circle,
    /// and its faces do not block (Q-2678).
    pub(super) fn walkable_with(
        &self,
        from: [f32; 3],
        to: [f32; 3],
        height_tolerance: f32,
        fall_window_open: bool,
        copies: &[Pose<'_>],
    ) -> Option<bool> {
        if !self.contains(to) {
            return None;
        }
        let [x, y, z] = to;
        let xz = Vec2::new(x, z);
        let solid = || {
            copies
                .iter()
                .filter_map(|pose| match pose {
                    Pose::Solid(faces) => Some(*faces),
                    Pose::Leaning { .. } => None,
                })
                .flatten()
        };
        let step_up = self.collision_settings.step_up;
        let ground = self.ground_among(xz, y, step_up, solid())?;
        let mut grounded = (y - ground).abs() <= height_tolerance;
        if !grounded {
            grounded = copies.iter().any(|pose| match *pose {
                Pose::Leaning {
                    upright,
                    leaned,
                    centre,
                    radius,
                } if xz.distance(centre) <= radius => {
                    // Each pose's ground with no step-up limit: the deck may be above a player still below it.
                    let heights =
                        [upright, leaned].map(|pose| self.ground_among(xz, y, None, solid().chain(pose)));
                    let [Some(a), Some(b)] = heights else {
                        return false;
                    };
                    (a.min(b) - height_tolerance..=a.max(b) + height_tolerance).contains(&y)
                }
                _ => false,
            });
        }
        if !(grounded || fall_window_open && y > ground && y <= from[1]) {
            return None;
        }
        let lift = Vec3::Y * self.collision_settings.probe_height;
        let a = Vec3::from_array(from) + lift;
        let b = Vec3::new(x, y.max(from[1]), z) + lift;
        let grid = &self.collision.grid;
        let sub = u32::from(grid.sub_cells_per_cell);
        if sub == 0 {
            return None;
        }
        let cells = self
            .collision
            .walk_sub_cells(a, b, false, self.collision_settings.max_cells + 1);
        // Refuse a segment whose collision traversal was truncated.
        (cells.len() <= self.collision_settings.max_cells
            && !cells.into_iter().any(|cell| {
                let main = (cell.j / sub) as usize * usize::from(grid.cells_x) + (cell.i / sub) as usize;
                let slot = ((cell.j % sub) * sub + cell.i % sub) as usize;
                self.collision
                    .cells
                    .get(main)
                    .and_then(|main| main.face_lists.get(slot))
                    .into_iter()
                    .flatten()
                    .filter_map(|&id| self.collision.faces.get(id as usize))
                    .any(|face| segment_hit(a, b, face.vertices, FaceTest::Front, 0.0).is_some())
            })
            && !solid().any(|&face| segment_hit(a, b, face, FaceTest::Front, 0.0).is_some()))
        .then_some(grounded)
    }

    /// ZON-044's ground height at `xz` for reference height `reference`, with `extra` faces counted as the zone's
    /// own: the nearest upward-facing surface to the reference (no higher than `step_up` above it), when it is above
    /// the terrain, else the terrain.
    fn ground_among<'a>(
        &self,
        xz: Vec2,
        reference: f32,
        step_up: Option<f32>,
        extra: impl Iterator<Item = &'a Triangle>,
    ) -> Option<f32> {
        let terrain = self.terrain.height_at(xz);
        let mut nearest = self.collision.surfaces(xz, reference, step_up).nearest;
        let limit = step_up.map_or(f32::INFINITY, |up| reference + up);
        for face in extra {
            let (low, high) = face
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), point| {
                    (low.min(point.y), high.max(point.y))
                });
            let top = Vec3::new(xz.x, high + 1.0, xz.y);
            let bottom = Vec3::new(xz.x, low - 1.0, xz.y);
            let Some(hit) = segment_hit(top, bottom, *face, FaceTest::Front, 0.0) else {
                continue;
            };
            let height = hit.point.y;
            let closer = nearest.is_none_or(|best| {
                let (d, best_d) = ((height - reference).abs(), (best - reference).abs());
                d < best_d || (d == best_d && height > best)
            });
            if height <= limit && closer {
                nearest = Some(height);
            }
        }
        match nearest.filter(|&height| terrain.is_none_or(|ground| height > ground)) {
            Some(height) => Some(height),
            None => terrain,
        }
    }

    pub(crate) fn contains(&self, [x, _, z]: [f32; 3]) -> bool {
        self.terrain.is_inside(Vec2::new(x, z))
    }

    pub(crate) fn arrival(&self, position: [f32; 3], heading: f32) -> Option<[f32; 3]> {
        self.correct_arrival(self.ground_point(position)?, heading)
    }

    /// Resolve ZON-044 ground within terrain at a point, before the placement applies ZON-050.
    pub(crate) fn ground_point(&self, [x, reference_y, z]: [f32; 3]) -> Option<[f32; 3]> {
        let xz = Vec2::new(x, z);
        let terrain = self.terrain.height_at(xz)?;
        let ground =
            self.collision
                .ground_height(xz, reference_y.max(terrain), &self.collision_settings, |_| {
                    Some(terrain)
                })?;
        Some([x, ground.height, z])
    }

    pub(crate) fn correct_arrival(&self, position: [f32; 3], heading: f32) -> Option<[f32; 3]> {
        if !position.iter().all(|coordinate| coordinate.is_finite())
            || !heading.is_finite()
            || !self.contains(position)
        {
            return None;
        }
        let (sin, cos) = heading.sin_cos();
        let corrected = self.collision.check_arrival(
            Vec3::from_array(position),
            Vec3::new(sin, 0.0, cos),
            &self.collision_settings,
            |xz| self.terrain.height_at(xz),
        );
        self.contains(corrected.to_array())
            .then_some(corrected.to_array())
    }
}

pub(crate) type ZoneMaps = BTreeMap<ZoneId, Arc<ZoneMap>>;

pub(crate) fn load(content: &ContentBundle) -> Result<ZoneMaps, ContentError> {
    let zones = content
        .tables
        .get(ZONES)
        .ok_or_else(|| invalid("missing zones table"))?;
    let collision_settings =
        CollisionSettings::from_profile(&content.profile).map_err(|error| invalid(error.to_string()))?;
    let terrain_settings = TerrainSettings::from_profile(&content.profile);
    content
        .hosted_zones
        .iter()
        .map(|(&id, server)| {
            let row = zones
                .get(u32::from(id))
                .ok_or_else(|| invalid(format!("missing row for zone {id}")))?;
            let asset = zone_asset(&content.resolver, &row).map_err(invalid)?;
            let map = load_map(content, server, &asset, collision_settings, terrain_settings)?;
            Ok((id, Arc::new(map)))
        })
        .collect()
}

pub(crate) fn validate_content(
    content: &ContentBundle,
    geometry: &BTreeMap<ZoneId, AssetId>,
    problems: &mut Vec<ContentProblem>,
) {
    record_problem(super::npc::Settings::load(&content.profile), problems);
    let settings = CollisionSettings::from_profile(&content.profile);
    let Some(collision_settings) = record_problem(settings, problems) else {
        return;
    };
    let terrain_settings = TerrainSettings::from_profile(&content.profile);
    for (id, asset) in geometry {
        let Some(server) = content.hosted_zones.get(id) else {
            continue;
        };
        if let Err(error) = load_map(content, server, asset, collision_settings, terrain_settings) {
            let message = match error {
                ContentError::Validation(message) => message,
                error => error.to_string(),
            };
            problems.push(ContentProblem::asset(server.asset_id.to_string(), message));
        }
    }
}

fn load_map(
    content: &ContentBundle,
    server: &HostedZone,
    asset: &AssetId,
    collision_settings: CollisionSettings,
    terrain_settings: TerrainSettings,
) -> Result<ZoneMap, ContentError> {
    let zone = zone::Zone::from_slice(&read(content, asset, AssetKind::Zone)?)
        .map_err(|error| invalid(format!("{asset}: {error}")))?;
    let terrain_id: AssetId = zone
        .header
        .terrain
        .parse()
        .map_err(|error| invalid(format!("{asset} terrain: {error}")))?;
    let terrain = terrain::read(&read(content, &terrain_id, AssetKind::Terrain)?)
        .and_then(|terrain| Terrain::new(terrain, terrain_settings))
        .map_err(|error| invalid(format!("{terrain_id}: {error}")))?;
    let map = ZoneMap {
        server: server.clone(),
        terrain,
        collision: collision(&zone),
        collision_settings,
        _zone: zone,
        surfaces: Surfaces::load(content, &server.data),
    };
    if map
        .arrival(map.server.data.start.position, map.server.data.start.heading)
        .is_none()
    {
        return Err(invalid(format!(
            "zone {} start is outside the usable terrain",
            server.id
        )));
    }
    Ok(map)
}

fn read(content: &ContentBundle, id: &AssetId, kind: AssetKind) -> Result<Vec<u8>, ContentError> {
    let asset = content
        .resolver
        .get(id)
        .filter(|asset| asset.entry().kind == kind && asset.entry().role != Role::Client)
        .ok_or_else(|| invalid(format!("{id}: expected server-accessible {kind} asset")))?;
    content
        .resolver
        .read(&asset.entry().id)
        .map_err(|error| invalid(format!("{id}: {error}")))
}

fn invalid(message: impl Into<String>) -> ContentError {
    ContentError::Validation(message.into())
}

// Adapt validated collision sections without client presentation assets.
// cs-world has an equivalent private adapter in assembly.rs; the two could share one.
fn collision(zone: &zone::Zone) -> ZoneCollision {
    let header = &zone.header;
    let count = usize::from(header.sub_cells_per_cell).pow(2);
    let face = |face: &zone::Face| Face {
        vertices: face.vertices.map(Vec3::from_array),
        flags: (u8::from(face.wall) * Face::WALL) | (u8::from(face.arrival) * Face::ARRIVAL),
    };
    let mut lists = zone.grid.lists.iter();
    let mut arrival = zone.arrival.as_ref().map(|arrival| arrival.lists.iter());
    let cells = zone
        .grid
        .cell_types
        .iter()
        .map(|kind| {
            let (kind, count) = match kind {
                zone::CellType::Absent => (CellKind::Absent, 0),
                zone::CellType::Normal => (CellKind::Normal, count),
                zone::CellType::NoCamera => (CellKind::NoCamera, count),
            };
            MainCell {
                kind,
                face_lists: lists.by_ref().take(count).map(<[u32]>::to_vec).collect(),
                arrival_face_lists: arrival.as_mut().map_or_else(Vec::new, |lists| {
                    lists.by_ref().take(count).map(<[u32]>::to_vec).collect()
                }),
            }
        })
        .collect();
    ZoneCollision {
        grid: Grid {
            origin: Vec2::from_array(header.grid_origin),
            sub_cell_size: header.sub_cell_size,
            sub_cells_per_cell: header.sub_cells_per_cell,
            cells_x: header.cells_x,
            cells_z: header.cells_z,
        },
        ray_top: header.ray_top,
        cells,
        faces: zone.faces.iter().map(face).collect(),
        arrival_faces: zone
            .arrival
            .as_ref()
            .map(|arrival| arrival.faces.iter().map(face).collect()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use cs_formats::zone_server::ZoneServer;
    use cs_profile::Profile;
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::*;

    /// The engine profile's defaults, the settings every test map uses unless it changes one.
    fn profile() -> Profile {
        Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
    }

    /// A zone map through the server's own adapter: terrain from x, z = −32 to 96 rising by
    /// `gradient` metres per metre of x (0 at x = −32), and `faces` in its one 32 m grid cell.
    fn map(gradient: f32, faces: Vec<zone::Face>, settings: CollisionSettings) -> ZoneMap {
        let profile = profile();
        let cell_types = vec![zone::CellType::Normal];
        let face_ids: Vec<u32> = (0..faces.len() as u32).collect();
        let zone = zone::Zone {
            header: zone::Header {
                grid_origin: [0.0, 0.0],
                sub_cell_size: 32.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
                map_min: [0.0, 0.0],
                map_max: [128.0, 128.0],
                ray_top: 256.0,
                terrain: "terrain/unit.csterrain".to_owned(),
            },
            shapes: Vec::new(),
            objects: Vec::new(),
            object_effects: Vec::new(),
            grid: zone::Grid {
                lists: zone::GridLists::from_lists(&cell_types, 1, [face_ids]).unwrap(),
                cell_types,
            },
            faces,
            arrival: None,
            areas: Vec::new(),
            sound_sets: Vec::new(),
            sound_areas: Vec::new(),
            lights: Vec::new(),
            flags: Vec::new(),
            birds: Vec::new(),
        };
        let server =
            ZoneServer::from_slice(b"format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n")
                .unwrap();
        ZoneMap {
            server: HostedZone {
                id: 1,
                asset_id: "zones/unit.cszsrv".parse().unwrap(),
                data: Arc::new(server),
            },
            terrain: Terrain::new(terrain_data(gradient), TerrainSettings::from_profile(&profile)).unwrap(),
            collision: collision(&zone),
            collision_settings: settings,
            _zone: zone,
            surfaces: Surfaces::default(),
        }
    }

    /// [`map`] flat at height 0 with no faces and the default collision settings, for other
    /// modules' tests that place characters on a zone (WAR-005 homes, for one).
    pub(crate) fn flat_map() -> Arc<ZoneMap> {
        Arc::new(map(0.0, Vec::new(), defaults()))
    }

    /// The terrain of [`map`]: x, z from −32 to 96, rising by `gradient` metres per metre of x.
    fn terrain_data(gradient: f32) -> terrain::Terrain {
        terrain::Terrain {
            header: terrain::Header {
                samples_per_side: 33,
                cell_size: 4.0,
                origin: [-32.0, 0.0],
                layer_blend: terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: (0..33 * 33)
                .map(|sample| (sample % 33) as f32 * 4.0 * gradient)
                .collect(),
            normals: None,
            cells: vec![
                terrain::Cell {
                    tiles: [terrain::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                32 * 32
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        }
    }

    fn defaults() -> CollisionSettings {
        CollisionSettings::from_profile(&profile()).unwrap()
    }

    fn face(vertices: [[f32; 3]; 3], arrival: bool) -> zone::Face {
        zone::Face {
            vertices,
            wall: false,
            arrival,
        }
    }

    /// An upward face at height `y` over the triangle (8, 8), (8, 24), (24, 8).
    fn floor(y: f32) -> zone::Face {
        face([[8.0, y, 8.0], [8.0, y, 24.0], [24.0, y, 8.0]], false)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// ZON-044: the ground at (x, z) for a reference height is the terrain, unless the nearest
    /// surface to that height (within `collision.step_up`, default 1 m, above it) is higher.
    #[test]
    fn zon_044_ground_is_the_terrain_or_the_nearest_surface_when_that_is_higher() {
        let gradient = 0.125;
        let terrain = |x: f32| (x + 32.0) * gradient;
        let map = map(gradient, vec![floor(20.0), floor(2.0)], defaults());
        assert_eq!(defaults().step_up, Some(1.0));

        // Away from every face: the terrain height, whatever the reference.
        for reference in [0.0, 30.0] {
            let [x, y, z] = map.ground_point([60.0, reference, 60.0]).unwrap();
            assert_eq!([x, z], [60.0, 60.0]);
            assert!(close(y, terrain(60.0)), "{y}");
        }
        // Standing on the face at 20 m (or within the step-up below it): that surface.
        for reference in [20.0, 20.5, 19.5] {
            let ground = map.ground_point([10.0, reference, 10.0]).unwrap();
            assert!(close(ground[1], 20.0), "{reference}: {ground:?}");
        }
        // On the terrain under it: the face at 20 m is beyond the step-up and the nearest
        // surface (2 m) is lower than the terrain (5.25 m), so the terrain is the ground.
        let ground = map.ground_point([10.0, terrain(10.0), 10.0]).unwrap();
        assert!(close(ground[1], terrain(10.0)), "{ground:?}");
        // Outside the terrain there is no ground.
        assert_eq!(map.ground_point([500.0, 0.0, 4.0]), None);
    }

    /// ZON-105 (Q-2678): a solid copy's faces are ground to stand on and block as the zone's own do; while a copy leans,
    /// a height between its two poses' ground is accepted within its circle and its faces do not block.
    #[test]
    fn zon_105_walkable_copies_are_ground_and_block_and_a_leaning_copy_relaxes_the_height() {
        use super::super::surfaces::Pose;
        let map = map(0.0, Vec::new(), defaults());
        let tolerance = 0.5;
        // A deck at 3 m from x = 10 to 20 (z 0 to 8), facing up, and a wall in the plane x = 30 facing −x.
        let v = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
        let deck = [
            [v(10.0, 3.0, 0.0), v(10.0, 3.0, 8.0), v(20.0, 3.0, 0.0)],
            [v(20.0, 3.0, 0.0), v(10.0, 3.0, 8.0), v(20.0, 3.0, 8.0)],
        ];
        let wall = [[v(30.0, -10.0, -10.0), v(30.0, -10.0, 40.0), v(30.0, 40.0, 4.0)]];
        let solid = [Pose::Solid(&deck), Pose::Solid(&wall)];
        let walk = |from: [f32; 3], to: [f32; 3], copies: &[Pose<'_>]| {
            map.walkable_with(from, to, tolerance, false, copies)
        };
        // On the deck: grounded; without it, 3 m above the terrain is refused.
        assert_eq!(walk([12.0, 3.0, 4.0], [14.0, 3.0, 4.0], &solid), Some(true));
        assert_eq!(walk([12.0, 3.0, 4.0], [14.0, 3.0, 4.0], &[]), None);
        // Beside the deck the terrain is the ground.
        assert_eq!(walk([12.0, 0.0, 12.0], [14.0, 0.0, 12.0], &solid), Some(true));
        // The copy's wall blocks from its front, not from behind.
        assert_eq!(walk([28.0, 0.0, 4.0], [32.0, 0.0, 4.0], &solid), None);
        assert_eq!(walk([32.0, 0.0, 4.0], [28.0, 0.0, 4.0], &solid), Some(true));
        assert_eq!(walk([28.0, 0.0, 4.0], [32.0, 0.0, 4.0], &[]), Some(true));

        // Leaning between no deck (upright: nothing under x 10–20) and the deck: within the circle any height from the
        // terrain to the deck is accepted, beyond it is not, and outside the circle the terrain rules.
        let upright = [[v(10.0, 0.0, 30.0), v(10.0, 10.0, 30.0), v(12.0, 0.0, 30.0)]];
        let leaning = [Pose::Leaning {
            upright: &upright,
            leaned: &deck,
            centre: Vec2::new(10.0, 4.0),
            radius: 11.0,
        }];
        assert_eq!(walk([12.0, 0.0, 4.0], [14.0, 1.5, 4.0], &leaning), Some(true));
        assert_eq!(walk([12.0, 3.0, 4.0], [14.0, 3.0, 4.0], &leaning), Some(true));
        assert_eq!(walk([12.0, 3.0, 4.0], [14.0, 4.0, 4.0], &leaning), None);
        assert_eq!(walk([40.0, 0.0, 4.0], [42.0, 1.5, 4.0], &leaning), None);
        // Its faces do not block meanwhile.
        let wall_leaning = [Pose::Leaning {
            upright: &wall,
            leaned: &wall,
            centre: Vec2::new(30.0, 4.0),
            radius: 50.0,
        }];
        assert_eq!(
            walk([28.0, 0.0, 4.0], [32.0, 0.0, 4.0], &wall_leaning),
            Some(true)
        );
    }

    /// ZON-102: a move is walkable when it ends inside the terrain, at the ground height within
    /// the tolerance or falling (above the ground, no higher than where it started, while the
    /// fall window is open), and the probe-height segment hits no face from the front.
    #[test]
    fn zon_102_walkable_moves_stay_on_the_terrain_near_the_ground_and_through_no_front_face() {
        // A wall in the plane x = 16 facing −x, from below the ground to 40 m up.
        let wall = face(
            [[16.0, -10.0, -10.0], [16.0, -10.0, 40.0], [16.0, 40.0, 4.0]],
            false,
        );
        let map = map(0.0, vec![wall], defaults());
        let tolerance = 0.5;
        let walk = |from: [f32; 3], to: [f32; 3], falling: bool| map.walkable(from, to, tolerance, falling);

        // On the ground: walkable and grounded.
        assert_eq!(walk([4.0, 0.0, 4.0], [6.0, 0.2, 4.0], false), Some(true));
        // Outside the terrain.
        assert_eq!(walk([4.0, 0.0, 4.0], [500.0, 0.0, 4.0], false), None);
        // Above the ground beyond the tolerance: refused unless falling, and a fall never
        // climbs above the height it started from.
        assert_eq!(walk([4.0, 3.0, 4.0], [6.0, 2.0, 4.0], false), None);
        assert_eq!(walk([4.0, 3.0, 4.0], [6.0, 2.0, 4.0], true), Some(false));
        assert_eq!(walk([4.0, 1.0, 4.0], [6.0, 2.0, 4.0], true), None);
        // Below the ground beyond the tolerance is never a fall.
        assert_eq!(walk([4.0, 0.0, 4.0], [6.0, -1.0, 4.0], true), None);
        // Through the wall from its front side: refused; from behind (front test): walkable.
        assert_eq!(walk([12.0, 0.0, 4.0], [20.0, 0.0, 4.0], false), None);
        assert_eq!(walk([20.0, 0.0, 4.0], [12.0, 0.0, 4.0], false), Some(true));
        // Alongside it: walkable.
        assert_eq!(walk([12.0, 0.0, 4.0], [12.0, 0.0, 12.0], false), Some(true));
    }

    /// ZON-102 (Q-1843): a move down keeps the segment level at q's height, so a step off a ledge
    /// is not refused by the ledge's own top face; the fall is judged by the height and fall-window
    /// rule.
    #[test]
    fn zon_102_a_step_off_a_ledge_is_a_fall_not_a_hit_on_the_ledge_top() {
        let top = 4.8;
        // A ledge top at 4.8 m over x 8..20, z 8..24, ending at the edge x = 20, with its side
        // facing +x down to the flat ground (0 m, 4.8 m below) beyond the edge.
        let ledge = vec![
            face([[8.0, top, 8.0], [8.0, top, 24.0], [20.0, top, 8.0]], false),
            face([[20.0, top, 8.0], [8.0, top, 24.0], [20.0, top, 24.0]], false),
            face([[20.0, 0.0, 24.0], [20.0, 0.0, 8.0], [20.0, top, 16.0]], false),
        ];
        let map = map(0.0, ledge, defaults());
        assert_eq!(defaults().probe_height, 0.5);
        let tolerance = 0.5;
        let walk = |from: [f32; 3], to: [f32; 3], falling: bool| map.walkable(from, to, tolerance, falling);
        // From just before the edge to just past it, one fall step (2 m) lower: the old segment to
        // p + probe height crossed the top face at x = 19.8, before the edge.
        let (q, p) = ([19.6, top, 16.0], [20.4, top - 2.0, 16.0]);
        assert_eq!(walk(q, p, true), Some(false));
        // The fall itself is still judged by the height rule: outside the fall window it is refused.
        assert_eq!(walk(q, p, false), None);
        // Walking along the ledge top stays grounded.
        assert_eq!(walk(q, [19.6, top, 18.0], false), Some(true));
    }

    /// ZON-102 (Q-1843): a climb (p higher than q) keeps the rising segment, so a face it rises
    /// into is still a hit even where a segment level at q's height would pass under it.
    #[test]
    fn zon_102_a_climb_keeps_the_rising_segment() {
        // Terrain rising 0.5 m per metre of x; a face at x = 13 facing −x, from 22.8 m up.
        let gradient = 0.5;
        let ground = |x: f32| (x + 32.0) * gradient;
        let hanging = face(
            [[13.0, 22.8, -10.0], [13.0, 22.8, 40.0], [13.0, 60.0, 4.0]],
            false,
        );
        let tolerance = 0.5;
        let (q, p) = ([10.0, ground(10.0), 4.0], [14.0, ground(14.0), 4.0]);
        // Without the face the climb is walkable and grounded.
        assert_eq!(
            map(gradient, Vec::new(), defaults()).walkable(q, p, tolerance, false),
            Some(true)
        );
        // The rising segment (probe height 0.5 m) crosses x = 13 at 23 m, into the face: refused,
        // though a segment level at q's height (21.5 m) would pass under it.
        assert_eq!(
            map(gradient, vec![hanging], defaults()).walkable(q, p, tolerance, false),
            None
        );
    }

    /// ZON-102 (Q-1843): a move down into a wall that blocks at q's height is still refused, even
    /// where the old segment, dropping to p's height, passed under the wall.
    #[test]
    fn zon_102_a_move_down_into_a_wall_at_the_start_height_is_refused() {
        // A face at x = 16 facing −x, from 4 m up.
        let wall = face([[16.0, 4.0, -10.0], [16.0, 4.0, 40.0], [16.0, 60.0, 4.0]], false);
        let tolerance = 0.5;
        // Falling from 4 m to 1 m across it: the segment stays at 4.5 m (probe height 0.5 m) and
        // hits the face (the segment down to p's height crossed x = 16 at 3 m, under it).
        let (q, p) = ([12.0, 4.0, 4.0], [20.0, 1.0, 4.0]);
        assert_eq!(
            map(0.0, vec![wall], defaults()).walkable(q, p, tolerance, true),
            None
        );
        // The same fall with no wall is walkable.
        assert_eq!(
            map(0.0, Vec::new(), defaults()).walkable(q, p, tolerance, true),
            Some(false)
        );
    }

    /// ZON-102 (Q-1843): a walking bot plans each step with its own copy of this test
    /// (`cs_bot::ground::ZoneGround::walkable`), built from the same zone and terrain data through
    /// cs-world's collision adapter. On level steps, steps down off a ledge and across a wall, and
    /// climbs, the bot accepts exactly the grounded moves the server accepts as grounded (the bot
    /// never plans falls).
    #[test]
    fn zon_102_the_bot_step_test_agrees_with_the_server_on_level_down_and_climbing_moves() {
        use cs_bot::ground::{HEIGHT_TOLERANCE, ZoneGround};

        let top = 1.5;
        // An upward ledge top at 1.5 m over x 8..`edge`, z 8..24.
        let ledge = |edge: f32| {
            vec![
                face([[8.0, top, 8.0], [8.0, top, 24.0], [edge, top, 8.0]], false),
                face([[edge, top, 8.0], [8.0, top, 24.0], [edge, top, 24.0]], false),
            ]
        };
        let mut walled = ledge(14.0);
        // A face along x = 16 facing −x from the ledge height up.
        walled.push(face(
            [[16.0, top, -10.0], [16.0, top, 40.0], [16.0, 60.0, 4.0]],
            false,
        ));
        let slope = |x: f32| (x + 32.0) * 0.5;
        // A face along x = 13 facing −x from 22.8 m up, over terrain rising 0.5 m per metre.
        let hanging = vec![face(
            [[13.0, 22.8, -10.0], [13.0, 22.8, 40.0], [13.0, 60.0, 4.0]],
            false,
        )];
        type Move = ([f32; 3], [f32; 3], Option<bool>);
        let cases: [(f32, Vec<zone::Face>, Vec<Move>); 3] = [
            (
                0.0,
                ledge(20.0),
                vec![
                    // Level on the ground and along the ledge top.
                    ([30.0, 0.0, 30.0], [32.0, 0.0, 30.0], Some(true)),
                    ([19.6, top, 16.0], [19.6, top, 18.0], Some(true)),
                    // Down off the edge onto the ground 1.5 m below: the segment stays at 2 m; one
                    // dropping to 0.5 m would cross the top face at x = 19.87.
                    ([19.6, top, 16.0], [20.4, 0.0, 16.0], Some(true)),
                ],
            ),
            (
                0.0,
                walled,
                vec![
                    // Level along the ledge, and on the ground under the face's bottom edge.
                    ([12.0, top, 16.0], [12.0, top, 20.0], Some(true)),
                    ([12.0, 0.0, 4.0], [20.0, 0.0, 4.0], Some(true)),
                    // Down from the ledge across the face: the level segment (2 m) hits it; one
                    // dropping to 0.5 m would cross x = 16 at 1.25 m, under it.
                    ([12.0, top, 16.0], [20.0, 0.0, 16.0], None),
                ],
            ),
            (
                0.5,
                hanging,
                vec![
                    // A climb rising into the face at x = 13 (at 23 m): refused, though a segment
                    // level at the start height (21.5 m) would pass under it.
                    ([10.0, slope(10.0), 4.0], [14.0, slope(14.0), 4.0], None),
                    // Up the slope short of the face, and down it through the face from behind.
                    ([4.0, slope(4.0), 4.0], [8.0, slope(8.0), 4.0], Some(true)),
                    ([14.0, slope(14.0), 4.0], [10.0, slope(10.0), 4.0], Some(true)),
                ],
            ),
        ];
        let settings = defaults();
        for (gradient, faces, moves) in cases {
            let map = map(gradient, faces, settings);
            let terrain =
                Terrain::new(terrain_data(gradient), TerrainSettings::from_profile(&profile())).unwrap();
            let bot = ZoneGround::new(&map._zone, terrain, settings, HEIGHT_TOLERANCE);
            for (from, to, expected) in moves {
                let server = map.walkable(from, to, HEIGHT_TOLERANCE, false);
                assert_eq!(server, expected, "server {from:?} -> {to:?}");
                assert_eq!(
                    bot.walkable(from, to),
                    server == Some(true),
                    "bot {from:?} -> {to:?} (server {server:?})"
                );
            }
        }
    }

    /// ZON-050: with `arrival.check` on (the default) a placement next to an `arrival` face is
    /// pushed `arrival.push` (1 m) off it, at the ground height there; open ground, faces without
    /// the flag and the switch turned off leave the point where it is.
    #[test]
    fn zon_050_arrival_pushes_the_point_off_a_nearby_arrival_face() {
        let settings = defaults();
        assert!(settings.arrival.check);
        assert_eq!(
            (
                settings.arrival.directions,
                settings.arrival.push,
                settings.arrival.lift
            ),
            (12, 1.0, 0.5)
        );
        // A wall in the plane z = 10.3, tested from its back by the reversed test.
        let wall = |arrival| {
            face(
                [[0.0, -10.0, 10.3], [40.0, -10.0, 10.3], [20.0, 40.0, 10.3]],
                arrival,
            )
        };
        // Facing +z (heading 0), 0.3 m short of the wall.
        let placed = [10.0, 0.0, 10.0];

        let corrected = map(0.0, vec![wall(true)], settings)
            .correct_arrival(placed, 0.0)
            .unwrap();
        assert!(
            close(corrected[0], 10.0) && close(corrected[1], 0.0) && close(corrected[2], 9.0),
            "{corrected:?}"
        );
        // On sloped terrain the pushed point takes the ground height where it lands.
        let gradient = 0.125;
        let sloped = map(gradient, vec![wall(true)], settings);
        let start = sloped.ground_point(placed).unwrap();
        let corrected = sloped.arrival(placed, 0.0).unwrap();
        assert!(close(corrected[2], 9.0), "{corrected:?}");
        assert!(close(corrected[1], (10.0 + 32.0) * gradient) && close(start[1], corrected[1]));

        // Open ground, a face without the flag, and the check switched off: unchanged.
        assert_eq!(
            map(0.0, Vec::new(), settings).correct_arrival(placed, 0.0),
            Some(placed)
        );
        assert_eq!(
            map(0.0, vec![wall(false)], settings).correct_arrival(placed, 0.0),
            Some(placed)
        );
        let mut off = settings;
        off.arrival.check = false;
        assert_eq!(
            map(0.0, vec![wall(true)], off).correct_arrival(placed, 0.0),
            Some(placed)
        );
        // A placement outside the terrain or not finite is refused.
        assert_eq!(
            map(0.0, Vec::new(), settings).correct_arrival([500.0, 0.0, 4.0], 0.0),
            None
        );
        assert_eq!(
            map(0.0, Vec::new(), settings).correct_arrival(placed, f32::NAN),
            None
        );
    }
}
