//! Content for the world unit tests (TST-007): `cs-testdata`'s synthetic package with the test's
//! profile parts, rule script, NPC tables, zone file, walk grid and terrain, written through the
//! real profile loader, table compiler, zone, terrain and walk-grid writers, package builder and
//! release manifest. The server reads the folder with its real loaders.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU64;
use std::path::PathBuf;

use cs_formats::table::source::{SourceFormat, SourceOptions, compile_format};
use cs_formats::table::{NoResolver, Table};
use cs_formats::walk::WalkGrid;
use cs_formats::zone::{Area, CellType, Face, Grid, GridLists, Header as ZoneHeader, Zone};
use cs_formats::{admitted, terrain};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, ClientVersions, FolderRules, Limits, PackageAsset, PackageBuilder,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role,
};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::{MemorySource, PROFILE_API, Profile};
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

pub const REALM: &str = "synthetic-test";
const START: &str = "format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n";

/// A release folder that lives as long as this value.
pub struct Release {
    _dir: TempDir,
    pub root: PathBuf,
}

/// What a test changes in the synthetic package. Everything not set stays as `cs-testdata`
/// builds it: zones 1 and 2 on one flat 128 m map, no NPCs, the default rules.
#[derive(Default)]
pub struct Content {
    files: BTreeMap<String, String>,
    parts: Vec<String>,
    zone: Option<String>,
    grid: Option<WalkGrid>,
    gradient: f32,
    faces: Vec<Face>,
    areas: Vec<Area>,
    assets: Vec<(String, AssetKind, Role, Vec<u8>)>,
}

impl Content {
    pub fn new() -> Self {
        Self::default()
    }

    /// A source file by its path in the package folder, added or replaced.
    pub fn file(mut self, path: &str, text: &str) -> Self {
        self.files.insert(path.to_owned(), text.to_owned());
        self
    }

    /// The profile part `profile/<name>.toml`, listed in the profile's manifest.
    pub fn part(mut self, name: &str, text: &str) -> Self {
        if !self.parts.iter().any(|part| part == name) {
            self.parts.push(name.to_owned());
        }
        self.file(&format!("profile/{name}.toml"), text)
    }

    /// The `entities` values part, which lives in its group folder (`profile/entities/entities.toml`).
    #[allow(
        dead_code,
        reason = "the unit_world target sets entity pacing; unit_server does not"
    )]
    pub fn entities(mut self, text: &str) -> Self {
        if !self.parts.iter().any(|part| part == "entities") {
            self.parts.push("entities".to_owned());
        }
        self.file(cs_profile::engine::entities::FILE, text)
    }

    /// The profile's rule script.
    pub fn rules(self, luau: &str) -> Self {
        self.file("profile/rules/unit.luau", luau)
    }

    pub fn templates(self, toml: &str) -> Self {
        self.file("tables/npc_templates.toml", toml)
    }

    pub fn combat(self, toml: &str) -> Self {
        self.file("tables/npc_combat.toml", toml)
    }

    /// The server file of zones 1 and 2 after its `format` and `start` lines (start (4, 0, 4)):
    /// top-level keys first, then spawns, warps, binds and weather.
    pub fn zone(mut self, body: &str) -> Self {
        self.zone = Some(body.to_owned());
        self
    }

    /// The zone's walk grid (SVD-021).
    pub fn grid(mut self, grid: WalkGrid) -> Self {
        self.grid = Some(grid);
        self
    }

    /// Terrain rising by `gradient` metres per metre of x, from 0 at x = −32.
    pub fn gradient(mut self, gradient: f32) -> Self {
        self.gradient = gradient;
        self
    }

    /// Collision faces of the zone asset, all in its one grid cell (32 m from the origin).
    pub fn faces(mut self, faces: Vec<Face>) -> Self {
        self.faces = faces;
        self
    }

    /// Areas of the zone asset (ZON-062), for area codes and area events.
    #[allow(dead_code, reason = "the unit_server target adds areas; unit_world does not")]
    pub fn areas(mut self, areas: Vec<Area>) -> Self {
        self.areas = areas;
        self
    }

    /// A built asset added as it is (a strings table, for one).
    #[allow(
        dead_code,
        reason = "the unit_server target adds strings tables; unit_world does not"
    )]
    pub fn asset(mut self, id: &str, kind: AssetKind, role: Role, bytes: Vec<u8>) -> Self {
        self.assets.push((id.to_owned(), kind, role, bytes));
        self
    }

    fn zone_bytes(&self) -> Vec<u8> {
        let cell_types = vec![CellType::Normal];
        let faces: Vec<u32> = (0..self.faces.len() as u32).collect();
        let lists = GridLists::from_lists(&cell_types, 1, [faces]).unwrap();
        Zone {
            header: ZoneHeader {
                grid_origin: [0.0, 0.0],
                sub_cell_size: if self.faces.is_empty() && self.areas.is_empty() {
                    4.0
                } else {
                    32.0
                },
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
            grid: Grid { cell_types, lists },
            faces: self.faces.clone(),
            arrival: None,
            areas: self.areas.clone(),
            sound_sets: Vec::new(),
            sound_areas: Vec::new(),
            lights: Vec::new(),
            flags: Vec::new(),
            birds: Vec::new(),
        }
        .to_bytes()
        .unwrap()
    }

    fn terrain_bytes(&self) -> Vec<u8> {
        terrain::write(&terrain::Terrain {
            header: terrain::Header {
                samples_per_side: 33,
                cell_size: 4.0,
                origin: [-32.0, 0.0],
                layer_blend: terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: (0..33 * 33)
                .map(|sample| (sample % 33) as f32 * 4.0 * self.gradient)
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
        })
        .unwrap()
    }

    /// Build the package as release 1 of [`REALM`], channel `live`.
    pub fn build(&self) -> Release {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let limits = Limits::default();
        let store = BlobStore::new(&root, limits);

        let mut files: BTreeMap<String, Vec<u8>> = cs_testdata::build_files().unwrap();
        let mut sources = self.files.clone();
        if !self.parts.is_empty() && !sources.contains_key("profile/profile.toml") {
            let mut parts = vec!["looks".to_owned()];
            parts.extend(self.parts.iter().cloned());
            sources.insert(
                "profile/profile.toml".to_owned(),
                format!(
                    "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = {parts:?}\n"
                ),
            );
        }
        let mut extra_assets: Vec<(AssetId, AssetKind, Role, Vec<u8>)> = Vec::new();
        if self.zone.is_some() || self.grid.is_some() {
            let mut server = String::from(START);
            if let Some(grid) = &self.grid {
                server.push_str("walk_grid = 'zones/unit.cswalk'\n");
                extra_assets.push((
                    "zones/unit.cswalk".parse().unwrap(),
                    AssetKind::Zone,
                    Role::Server,
                    grid.to_bytes().unwrap(),
                ));
            }
            server.push_str(self.zone.as_deref().unwrap_or(""));
            sources.insert("zones/synthetic.cszsrv".to_owned(), server);
        }
        files.extend(sources.into_iter().map(|(id, text)| (id, text.into_bytes())));

        // The profile decides each table's schema, as it does for the packer.
        let mut profile_files = MemorySource::new();
        for (id, bytes) in &files {
            if id.starts_with("profile/") && !id.ends_with(".luau") {
                profile_files.insert(id, bytes.clone());
            }
        }
        let profile = Profile::load(
            &profile_files,
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();

        let rules = FolderRules::default();
        let mut assets: Vec<(AssetId, AssetKind, Role, Vec<u8>)> = Vec::new();
        for (rel, raw) in &files {
            if rel == "package.toml"
                || rel.starts_with("world-inputs/")
                || [".terrain.toml", ".zone.toml", ".png", ".tga"]
                    .iter()
                    .any(|suffix| rel.ends_with(suffix))
            {
                continue;
            }
            let source_id: AssetId = rel.parse().unwrap();
            let Some(kind) = rules.kind_for(&source_id) else {
                continue;
            };
            let mut role = rules.role_for(&source_id);
            if cs_server_data::profiles::is_world_file(rel) {
                role = Role::Server;
            }
            if matches!(
                rel.as_str(),
                "tables/item_looks.toml" | "tables/looks.toml" | "tables/effects.toml" | "tables/sound.toml"
            ) {
                role = Role::Client;
            }
            if kind != AssetKind::Table {
                assets.push((source_id, kind, role, raw.clone()));
                continue;
            }
            let (name, extension) = rel.strip_prefix("tables/").unwrap().rsplit_once('.').unwrap();
            let format = match extension {
                "csv" => SourceFormat::Csv,
                "toml" => SourceFormat::Toml,
                other => panic!("unknown table source extension {other}"),
            };
            let schema = profile.tables().schema(name).unwrap();
            let compiled = compile_format(schema, rel, raw, format, &NoResolver, &SourceOptions::default())
                .unwrap()
                .bytes;
            Table::from_bytes_expecting(&compiled, schema).unwrap();
            if let Some(required) = cs_profile::engine::npcs::table_role(name) {
                role = required;
            }
            assets.push((
                cs_profile::compiled_table_id(name).parse().unwrap(),
                kind,
                role,
                compiled,
            ));
        }
        assets.push((
            "zones/synthetic.cszone".parse().unwrap(),
            AssetKind::Zone,
            Role::Both,
            self.zone_bytes(),
        ));
        assets.push((
            "terrain/synthetic.csterrain".parse().unwrap(),
            AssetKind::Terrain,
            Role::Both,
            self.terrain_bytes(),
        ));
        assets.extend(extra_assets);
        assets.extend(
            self.assets
                .iter()
                .map(|(id, kind, role, bytes)| (id.parse().unwrap(), *kind, *role, bytes.clone())),
        );

        let mut builder =
            PackageBuilder::new(&store, "test.synthetic".parse().unwrap(), Version::new(1, 0, 0));
        builder.set_profile_api(Some(PROFILE_API.major));
        for (id, kind, role, bytes) in &assets {
            builder
                .add_asset(PackageAsset {
                    id: id.clone(),
                    kind: *kind,
                    format: admitted::current(kind.as_str()).unwrap(),
                    role: *role,
                    bytes,
                    already_compressed: false,
                })
                .unwrap();
        }
        let (manifest, manifest_hash) = builder.build().unwrap();
        let release = ReleaseManifest::new(
            ReleaseIdentity {
                realm: REALM.parse().unwrap(),
                channel: "live".parse().unwrap(),
                release: NonZeroU64::MIN,
            },
            OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: manifest.name().clone(),
                version: manifest.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: Version::new(0, 1, 0),
                recommended: Version::new(0, 1, 0),
            },
        )
        .unwrap();
        let channels = root.join("channels");
        fs::create_dir_all(&channels).unwrap();
        fs::write(
            channels.join("live.release"),
            release.encode_zstd(&limits).unwrap(),
        )
        .unwrap();
        Release { _dir: dir, root }
    }
}
