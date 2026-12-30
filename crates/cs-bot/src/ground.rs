//! Ground heights for walking bots (WLD-010, ZON-044): a bot reports the height of the ground under
//! each point it walks to, as a client that follows its own terrain does, instead of keeping the
//! height it entered the zone at.
//!
//! [`ReleaseGround`] reads the zones from the content release the server loads, through the same
//! readers: the release manifest and resolver (`cs-pack-core`), the profile (`cs-profile`), the zones
//! table, the zone and terrain formats (`cs-formats`) and the terrain and collision queries
//! (`cs-world`). A height is the server's ground point: the terrain height, or a walkable collision
//! surface above it within the step-up of the walker's height. A step is the server's walkability
//! test (ZON-102): it ends on the terrain at the ground height, and its segment at the probe height
//! crosses no collision face from the front, so a bot never sends a step the server refuses for
//! a wall.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use cs_formats::admitted::ADMITTED;
use cs_formats::{terrain as format_terrain, zone as format_zone};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, Limits, ReleaseManifest, Resolver, Role, SupportedFormats,
};
use cs_profile::engine::items::ItemProfile;
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::{ProfileSource, SourceError, TableOpenError};
use cs_world::assembly::{map_collision, zone_table};
use cs_world::collision::{CollisionSettings, FaceTest, ZoneCollision, segment_hit};
use cs_world::items::{ItemAudience, ItemCatalog, ItemValue};
use cs_world::terrain::{Terrain, TerrainSettings};
use glam::{Vec2, Vec3};

use crate::reach::Reach;
use crate::repair::RepairBook;
use crate::skills::{SkillBook, read_book};

/// The largest release manifest file the bot reads.
const MAX_RELEASE_BYTES: u64 = 64 << 20;
/// `move.height_tolerance`'s default (WLD-010).
pub const HEIGHT_TOLERANCE: f32 = 2.0;

/// Where the ground is in each zone.
pub trait Ground: Send + Sync {
    /// The ground height at `point`'s x and z in `zone`, for a walker at `point`'s height; `None`
    /// outside the zone's terrain or in a zone this source does not know.
    fn height(&self, zone: u16, point: [f32; 3]) -> Option<f32>;

    /// The ground height a walker at `from` in `zone` reaches stepping to `to`'s x and z, when the
    /// server's walkability test (ZON-102) accepts that step; `None` when it refuses it. A source
    /// that knows only heights accepts every step onto ground.
    fn step(&self, zone: u16, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
        self.height(zone, [to[0], from[1], to[2]])
    }

    /// The release's reach settings (WLD-080, INP-064); a source without them has the defaults.
    fn reach(&self) -> Reach {
        Reach::default()
    }
}

/// Any function of zone and point is a ground source (synthetic terrain in tests).
impl<F> Ground for F
where
    F: Fn(u16, [f32; 3]) -> Option<f32> + Send + Sync,
{
    fn height(&self, zone: u16, point: [f32; 3]) -> Option<f32> {
        self(zone, point)
    }
}

/// One zone's terrain and collision surfaces.
#[derive(Debug)]
pub struct ZoneGround {
    terrain: Terrain,
    collision: ZoneCollision,
    settings: CollisionSettings,
    /// `move.height_tolerance`.
    height_tolerance: f32,
}

impl ZoneGround {
    /// The ground of a decoded zone asset over its decoded terrain, with the server's
    /// `move.height_tolerance`.
    pub fn new(
        zone: &format_zone::Zone,
        terrain: Terrain,
        settings: CollisionSettings,
        height_tolerance: f32,
    ) -> Self {
        Self {
            terrain,
            collision: map_collision(zone),
            settings,
            height_tolerance,
        }
    }

    /// The server's ground point (ZON-044) at `point`'s x and z: the terrain height, or the nearest
    /// walkable surface above it within the step-up of `point`'s height (or of the terrain, when
    /// `point` is below it). `None` outside the terrain.
    pub fn height(&self, [x, reference, z]: [f32; 3]) -> Option<f32> {
        let xz = Vec2::new(x, z);
        if !self.terrain.is_inside(xz) {
            return None;
        }
        let terrain = self.terrain.height_at(xz)?;
        self.collision
            .ground_height(xz, reference.max(terrain), &self.settings, |_| Some(terrain))
            .map(|ground| ground.height)
    }

    /// The ground height of `to`'s x and z for a walker at `from` ([`Self::height`] with `from`'s
    /// height as the reference), when the server's walkability test accepts the step from `from`
    /// to that point; `None` when it refuses it.
    pub fn step(&self, from: [f32; 3], [x, _, z]: [f32; 3]) -> Option<f32> {
        let height = self.height([x, from[1], z])?;
        self.walkable(from, [x, height, z]).then_some(height)
    }

    /// ZON-102 as the server tests a grounded step from its last accepted point `from` to `to`:
    /// `to` is inside the terrain, within `move.height_tolerance` of the ground height there with
    /// `to`'s height as the reference, and the segment from `from` to `to` raised by
    /// `collision.probe_height` hits no face of the sub-cells it crosses from the front (a
    /// traversal longer than `collision.max_cells` is refused). A move down keeps the segment level
    /// at `from`'s height (Q-1843), so a step off a ledge does not cut down through the ledge's own
    /// top face, and a wall at `from`'s height is a hit even where a dropping segment would pass
    /// under it; a climb keeps the rising segment. Falls are never planned.
    pub fn walkable(&self, from: [f32; 3], to: [f32; 3]) -> bool {
        let [x, y, z] = to;
        let xz = Vec2::new(x, z);
        if !self.terrain.is_inside(xz) {
            return false;
        }
        let Some(ground) = self
            .collision
            .ground_height(xz, y, &self.settings, |xz| self.terrain.height_at(xz))
        else {
            return false;
        };
        if (y - ground.height).abs() > self.height_tolerance {
            return false;
        }
        let lift = Vec3::Y * self.settings.probe_height;
        let a = Vec3::from_array(from) + lift;
        let b = Vec3::new(x, y.max(from[1]), z) + lift;
        let grid = &self.collision.grid;
        let sub = u32::from(grid.sub_cells_per_cell);
        if sub == 0 {
            return false;
        }
        let cells = self
            .collision
            .walk_sub_cells(a, b, false, self.settings.max_cells + 1);
        cells.len() <= self.settings.max_cells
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
    }
}

/// Why a release's ground could not be read.
#[derive(Debug, thiserror::Error)]
pub enum GroundError {
    #[error("{path}: {message}")]
    Release { path: PathBuf, message: String },
    #[error("profile: {0}")]
    Profile(String),
    #[error("zones table: {0}")]
    Zones(String),
}

/// The zones of a content release, each loaded the first time a bot asks for it and shared by all
/// bots of the process. A zone that fails to load answers `None` everywhere; its error is kept for
/// [`ReleaseGround::problems`].
pub struct ReleaseGround {
    resolver: Resolver,
    collision: CollisionSettings,
    terrain: TerrainSettings,
    /// `move.height_tolerance`.
    height_tolerance: f32,
    reach: Reach,
    /// The zone asset of each zone ID.
    zones: BTreeMap<u16, String>,
    /// The aim, cost and cooldown group of the release's skills (engine #93); empty when the
    /// release has no `skills` table.
    skills: Arc<SkillBook>,
    /// Why the skills could not be read, when they could not.
    skills_problem: Option<String>,
    /// The default `repair_price` inputs of the release's items (`--repair`, engine #240), or why
    /// its item tables could not be read.
    repair: Result<Arc<RepairBook>, String>,
    loaded: Mutex<BTreeMap<u16, Result<Arc<ZoneGround>, String>>>,
}

impl std::fmt::Debug for ReleaseGround {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseGround")
            .field("zones", &self.zones)
            .finish_non_exhaustive()
    }
}

impl ReleaseGround {
    /// Opens the release at `path` as the server finds it: a `.release` file, or a folder holding
    /// `channels/<channel>.release` (or a `current` file naming the release file), with the blob
    /// store beside it. The release is read, not verified: the server has verified it.
    pub fn open(path: &Path, channel: &str) -> Result<Self, GroundError> {
        let release_error = |path: &Path, message: String| GroundError::Release {
            path: path.to_path_buf(),
            message,
        };
        let (release_path, store_root) = locate_release(path, channel)?;
        let size = fs::metadata(&release_path)
            .map_err(|error| release_error(&release_path, error.to_string()))?
            .len();
        if size > MAX_RELEASE_BYTES {
            return Err(release_error(
                &release_path,
                format!("larger than {MAX_RELEASE_BYTES} bytes"),
            ));
        }
        let bytes =
            fs::read(&release_path).map_err(|error| release_error(&release_path, error.to_string()))?;
        let limits = Limits::default();
        let manifest = ReleaseManifest::decode_zstd(&bytes, &limits)
            .map_err(|error| release_error(&release_path, error.to_string()))?;
        let supported = SupportedFormats::from_admitted(
            ADMITTED
                .iter()
                .map(|entry| (entry.kind, entry.oldest, entry.current)),
        )
        .map_err(|error| release_error(&release_path, error.to_string()))?;
        let store = BlobStore::new(&store_root, limits);
        let resolver = Resolver::resolve(&manifest, &store, &supported)
            .map_err(|error| release_error(&release_path, error.to_string()))?;
        let items = load_profile(&resolver)?;
        let profile = items.profile().clone();
        let source = ReleaseSource(&resolver);
        let table = zone_table(&profile, &source).map_err(|error| GroundError::Zones(error.to_string()))?;
        let mut zones = BTreeMap::new();
        for row in table.iter() {
            let id = u16::try_from(row.id)
                .map_err(|_| GroundError::Zones(format!("zone id {} is out of range", row.id)))?;
            zones.insert(id, row.zone.to_owned());
        }
        let (skills, skills_problem) = match profile.tables().open_from(&source, "skills") {
            Ok(table) => (read_book(&table), None),
            Err(TableOpenError::Source {
                error: SourceError::NotFound(_),
                ..
            }) => (SkillBook::new(), None),
            Err(error) => (SkillBook::new(), Some(error.to_string())),
        };
        let repair = repair_book(items, &source);
        Ok(Self {
            skills: Arc::new(skills),
            skills_problem,
            repair,
            collision: CollisionSettings::from_profile(&profile)
                .map_err(|error| GroundError::Profile(error.to_string()))?,
            terrain: TerrainSettings::from_profile(&profile),
            height_tolerance: profile
                .float("move.height_tolerance")
                .map_or(HEIGHT_TOLERANCE, |tolerance| tolerance as f32),
            reach: Reach::from_profile(&profile),
            resolver,
            zones,
            loaded: Mutex::new(BTreeMap::new()),
        })
    }

    /// The zones of the release's zones table.
    pub fn zones(&self) -> impl Iterator<Item = u16> + '_ {
        self.zones.keys().copied()
    }

    /// The ground of `zone`, loading it on first use.
    pub fn zone(&self, zone: u16) -> Result<Arc<ZoneGround>, String> {
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        loaded
            .entry(zone)
            .or_insert_with(|| self.load(zone).map(Arc::new))
            .clone()
    }

    /// The zones that failed to load, with why.
    pub fn problems(&self) -> Vec<(u16, String)> {
        self.loaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|(&zone, loaded)| loaded.as_ref().err().map(|error| (zone, error.clone())))
            .collect()
    }

    /// The release's skills as bots aim them (`skills` table, SKS-001).
    pub fn skill_book(&self) -> Arc<SkillBook> {
        self.skills.clone()
    }

    /// Why the release's `skills` table could not be read, when it could not: bots then cast
    /// without its data.
    pub fn skills_problem(&self) -> Option<&str> {
        self.skills_problem.as_deref()
    }

    /// The prices of the repair step (`--repair`): ISV-140's default `repair_price` with the
    /// release's item columns and `repair.divisor`, or why its item tables could not be read.
    pub fn repair_book(&self) -> Result<Arc<RepairBook>, &str> {
        self.repair.as_ref().map(Arc::clone).map_err(String::as_str)
    }

    fn load(&self, zone: u16) -> Result<ZoneGround, String> {
        let asset = self
            .zones
            .get(&zone)
            .ok_or_else(|| format!("zone {zone} is not in the zones table"))?;
        let bytes = self.read(asset, AssetKind::Zone)?;
        let decoded = format_zone::Zone::from_slice(&bytes).map_err(|error| format!("{asset}: {error}"))?;
        let terrain_id = &decoded.header.terrain;
        let terrain = format_terrain::read(&self.read(terrain_id, AssetKind::Terrain)?)
            .and_then(|terrain| Terrain::new(terrain, self.terrain))
            .map_err(|error| format!("{terrain_id}: {error}"))?;
        Ok(ZoneGround::new(
            &decoded,
            terrain,
            self.collision,
            self.height_tolerance,
        ))
    }

    /// An asset the server may read, as the server reads it.
    fn read(&self, id: &str, kind: AssetKind) -> Result<Vec<u8>, String> {
        let key: AssetId = id.parse().map_err(|error| format!("{id}: {error}"))?;
        self.resolver
            .get(&key)
            .filter(|asset| asset.entry().kind == kind && asset.entry().role != Role::Client)
            .ok_or_else(|| format!("{id}: expected a server-accessible {kind} asset"))?;
        self.resolver.read(&key).map_err(|error| format!("{id}: {error}"))
    }
}

impl Ground for ReleaseGround {
    fn height(&self, zone: u16, point: [f32; 3]) -> Option<f32> {
        self.zone(zone).ok()?.height(point)
    }

    fn step(&self, zone: u16, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
        self.zone(zone).ok()?.step(from, to)
    }

    fn reach(&self) -> Reach {
        self.reach
    }
}

/// The release file and blob store root for `path`, as the server's `content.path` names them.
fn locate_release(path: &Path, channel: &str) -> Result<(PathBuf, PathBuf), GroundError> {
    let missing = |path: &Path| GroundError::Release {
        path: path.to_path_buf(),
        message: "no release there".to_owned(),
    };
    if path.is_file() {
        let parent = path.parent().ok_or_else(|| missing(path))?;
        let root = if parent.file_name().is_some_and(|name| name == "channels") {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        return Ok((path.to_path_buf(), root.to_path_buf()));
    }
    if path.is_dir() {
        let release = path.join("channels").join(format!("{channel}.release"));
        if release.is_file() {
            return Ok((release, path.to_path_buf()));
        }
        let marker = path.join("current");
        if let Ok(text) = fs::read_to_string(&marker) {
            let candidate = path.join(text.trim());
            if !text.trim().is_empty() && candidate.is_file() {
                return Ok((candidate, path.to_path_buf()));
            }
        }
        return Err(missing(&release));
    }
    Err(missing(path))
}

/// The release's items as the server's catalog resolves them, for the repair step's prices: each
/// item number's `price` and `durability_max`, as the server's default `repair_price` reads them.
fn repair_book(items: ItemProfile, source: &dyn ProfileSource) -> Result<Arc<RepairBook>, String> {
    let divisor = items
        .profile()
        .int("repair.divisor")
        .and_then(|divisor| u64::try_from(divisor).ok())
        .unwrap_or_default();
    let catalog =
        ItemCatalog::open(items, source, ItemAudience::Server).map_err(|error| error.to_string())?;
    Ok(Arc::new(RepairBook::new(divisor, move |number| {
        let item = catalog.resolve(number)?;
        let price = match item.get("price") {
            Some(ItemValue::UInt(price)) => price,
            _ => 0,
        };
        let max = item
            .get("durability_max")
            .and_then(|max| max.as_u32())
            .unwrap_or_default();
        Some((price, max))
    })))
}

/// The profile as the server loads it, with the item entries and without running rule scripts: a
/// bot needs the terrain and collision settings, the zones table and the items.
fn load_profile(resolver: &Resolver) -> Result<ItemProfile, GroundError> {
    let schema = profile_schema().map_err(|error| GroundError::Profile(error.to_string()))?;
    let tables = engine_tables().map_err(|error| GroundError::Profile(error.to_string()))?;
    ItemProfile::load_with_rule_exports(&ReleaseSource(resolver), &schema, &tables, |_, _, _| {
        Ok(Vec::new())
    })
    .map_err(|error| GroundError::Profile(error.to_string()))
}

/// The release's assets as a profile source, as the server reads them.
struct ReleaseSource<'a>(&'a Resolver);

impl ProfileSource for ReleaseSource<'_> {
    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        let key: AssetId = id.parse().ok()?;
        Some(self.0.get(&key)?.entry().kind)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        Ok(self
            .0
            .assets_for(Role::Both)
            .map(|asset| asset.entry().id.as_str())
            .filter(|id| id.starts_with(prefix))
            .map(str::to_owned)
            .collect())
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        let key: AssetId = id.parse().map_err(|_| SourceError::InvalidAssetId(id.into()))?;
        let asset = self.0.get(&key).ok_or_else(|| SourceError::NotFound(id.into()))?;
        if asset.entry().size > max_bytes as u64 {
            return Err(SourceError::TooLarge {
                id: id.into(),
                len: asset.entry().size,
                max: max_bytes,
            });
        }
        self.0.read(&key).map_err(|error| SourceError::Io {
            id: id.into(),
            message: error.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use cs_formats::zone::{CellType, Face, Grid, GridLists, Header};
    use cs_profile::Profile;

    use super::*;

    /// A 128 m square rising by `gradient` per metre of x from 0 at x = −32 (inside from one 4 m
    /// cell off each edge), with the collision faces `faces`.
    fn sloped(gradient: f32, faces: Vec<Face>) -> ZoneGround {
        let cell_types = vec![CellType::Normal];
        let list: Vec<u32> = (0..faces.len() as u32).collect();
        let zone = format_zone::Zone {
            header: Header {
                grid_origin: [0.0, 0.0],
                sub_cell_size: 32.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
                map_min: [0.0, 0.0],
                map_max: [128.0, 128.0],
                ray_top: 256.0,
                terrain: "terrain/synthetic.csterrain".to_owned(),
            },
            shapes: Vec::new(),
            objects: Vec::new(),
            object_effects: Vec::new(),
            grid: Grid {
                lists: GridLists::from_lists(&cell_types, 1, [list]).unwrap(),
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
        let terrain = format_terrain::Terrain {
            header: format_terrain::Header {
                samples_per_side: 33,
                cell_size: 4.0,
                origin: [-32.0, 0.0],
                layer_blend: format_terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: (0..33 * 33)
                .map(|sample| (sample % 33) as f32 * 4.0 * gradient)
                .collect(),
            normals: None,
            cells: vec![
                format_terrain::Cell {
                    tiles: [format_terrain::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                32 * 32
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let terrain = Terrain::new(terrain, TerrainSettings::from_profile(&profile)).unwrap();
        ZoneGround::new(
            &zone,
            terrain,
            CollisionSettings::from_profile(&profile).unwrap(),
            HEIGHT_TOLERANCE,
        )
    }

    #[test]
    fn wld_010_zone_ground_is_the_terrain_height_or_a_surface_within_step_up() {
        let gradient = 0.25;
        let ground = sloped(
            gradient,
            vec![Face {
                vertices: [[28.0, 20.0, 2.0], [28.0, 20.0, 6.0], [32.0, 20.0, 2.0]],
                wall: false,
                arrival: false,
            }],
        );
        for x in [0.0f32, 3.5, 10.0, 17.25, 40.0] {
            let y = ground.height([x, 0.0, 10.0]).unwrap();
            assert!((y - (x + 32.0) * gradient).abs() < 1e-3, "{x}: {y}");
        }
        // A walker on the platform stays on it; one under it walks the terrain.
        assert!((ground.height([28.5, 20.0, 4.5]).unwrap() - 20.0).abs() < 1e-3);
        let under = ground.height([28.5, 0.0, 4.5]).unwrap();
        assert!((under - 60.5 * gradient).abs() < 1e-3, "{under}");
        // Outside the terrain, or within its edge margin, there is no ground.
        assert_eq!(ground.height([-40.0, 0.0, 10.0]), None);
        assert_eq!(ground.height([10.0, 0.0, 3.0]), None);
        assert_eq!(ground.height([10.0, 0.0, 200.0]), None);
    }

    /// ZON-102 (engine #79): a bot's step is the server's walkability test. Through a wall from its
    /// front side it is refused, however short; from behind it and alongside it, it is walkable;
    /// off the terrain it is refused.
    #[test]
    fn zon_102_a_step_through_a_wall_from_its_front_is_refused() {
        // A wall along x = 16 facing −x, from below the ground to 40 m up.
        let wall = Face {
            vertices: [[16.0, -10.0, -10.0], [16.0, -10.0, 40.0], [16.0, 40.0, 4.0]],
            wall: true,
            arrival: false,
        };
        let ground = sloped(0.0, vec![wall]);
        assert_eq!(ground.step([12.0, 0.0, 10.0], [20.0, 0.0, 10.0]), None);
        assert_eq!(ground.step([15.8, 0.0, 10.0], [16.2, 0.0, 10.0]), None);
        assert_eq!(ground.step([20.0, 0.0, 10.0], [12.0, 0.0, 10.0]), Some(0.0));
        assert_eq!(ground.step([12.0, 0.0, 10.0], [12.0, 0.0, 20.0]), Some(0.0));
        assert_eq!(ground.step([12.0, 0.0, 10.0], [-40.0, 0.0, 10.0]), None);
        // The trait's step is the zone's; a height-only source accepts every step onto ground.
        let heights = |_: u16, [x, _, _]: [f32; 3]| (x < 100.0).then_some(1.0);
        assert_eq!(heights.step(1, [12.0, 0.0, 10.0], [20.0, 5.0, 10.0]), Some(1.0));
        assert_eq!(heights.step(1, [12.0, 0.0, 10.0], [120.0, 5.0, 10.0]), None);
        assert_eq!(heights.reach(), Reach::default());
    }

    /// ZON-102 (Q-1843): a bot's grounded step down keeps the segment level at its start height,
    /// as the server's test does. A step off a ledge is not cut by the ledge's own top face, and a
    /// wall at the start height is a hit even where a segment dropping to the end height would
    /// pass under it.
    #[test]
    fn zon_102_a_step_down_keeps_the_segment_level_at_the_start_height() {
        let top = 1.5;
        // An upward ledge top at 1.5 m over x 8..`edge`, z 8..24, above flat ground at 0 m.
        let ledge = |edge: f32| {
            [
                [[8.0, top, 8.0], [8.0, top, 24.0], [edge, top, 8.0]],
                [[edge, top, 8.0], [8.0, top, 24.0], [edge, top, 24.0]],
            ]
            .map(|vertices| Face {
                vertices,
                wall: false,
                arrival: false,
            })
            .to_vec()
        };
        // Stepping off the edge at x = 20 onto the ground 1.5 m below (within the tolerance): a
        // segment dropping from 2 m to 0.5 m (probe height 0.5 m) crossed the top at x = 19.87.
        let off = sloped(0.0, ledge(20.0));
        assert_eq!(off.step([19.6, top, 16.0], [20.4, top, 16.0]), Some(0.0));
        assert!(off.walkable([19.6, top, 16.0], [20.4, 0.0, 16.0]));
        // Along the ledge top it stays on it.
        assert_eq!(off.step([19.6, top, 16.0], [19.6, top, 18.0]), Some(top));

        // A wall along x = 16 facing −x from 1.5 m up, beyond a ledge ending at x = 14. Stepping
        // from the ledge across the wall to the ground: the level segment (2 m) hits it, where a
        // segment dropping to 0.5 m crossed x = 16 at 1.25 m, under it.
        let mut faces = ledge(14.0);
        faces.push(Face {
            vertices: [[16.0, top, -10.0], [16.0, top, 40.0], [16.0, 40.0, 4.0]],
            wall: true,
            arrival: false,
        });
        let walled = sloped(0.0, faces);
        assert_eq!(walled.step([12.0, top, 16.0], [20.0, top, 16.0]), None);
        assert!(!walled.walkable([12.0, top, 16.0], [20.0, 0.0, 16.0]));
        // Without the wall the same step is walkable.
        assert_eq!(
            sloped(0.0, ledge(14.0)).step([12.0, top, 16.0], [20.0, top, 16.0]),
            Some(0.0)
        );
    }

    #[test]
    fn wld_010_a_missing_release_is_an_error_naming_the_path() {
        let missing = Path::new("/nonexistent/synthetic-release");
        let error = ReleaseGround::open(missing, "live").unwrap_err();
        assert!(error.to_string().contains("synthetic-release"), "{error}");
    }
}
