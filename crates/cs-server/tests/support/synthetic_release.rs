//! A small synthetic release folder for the in-process unit tests (TST-007), built through the
//! real writers: `cs-testdata`'s source files, the profile loader and table compiler, the zone
//! and terrain writers, the package builder and the release manifest. The server then reads it
//! with its real loaders. The acceptance suite's builder in `acceptance.rs` does the same with
//! more overrides.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU64;
use std::path::PathBuf;

use cs_formats::table::source::{SourceFormat, SourceOptions, compile_format};
use cs_formats::table::{NoResolver, Table};
use cs_formats::zone::{CellType, Grid, GridLists, Header as ZoneHeader, Zone};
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

/// A release folder that lives as long as this value.
pub struct SyntheticRelease {
    _dir: TempDir,
    pub root: PathBuf,
}

fn zone_bytes() -> Vec<u8> {
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [Vec::<u32>::new()]).unwrap();
    Zone {
        header: ZoneHeader {
            grid_origin: [0.0, 0.0],
            sub_cell_size: 4.0,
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
        faces: Vec::new(),
        arrival: None,
        areas: Vec::new(),
        sound_sets: Vec::new(),
        sound_areas: Vec::new(),
        lights: Vec::new(),
        flags: Vec::new(),
        birds: Vec::new(),
    }
    .to_bytes()
    .unwrap()
}

fn terrain_bytes() -> Vec<u8> {
    terrain::write(&terrain::Terrain {
        header: terrain::Header {
            samples_per_side: 33,
            cell_size: 4.0,
            origin: [-32.0, 0.0],
            layer_blend: terrain::LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: vec![0.0; 33 * 33],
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

/// Build the `test.synthetic` package as release 1 of [`REALM`], channel `live`. `extra_files`
/// adds or replaces source files by their path in the package folder (`profile/…`, `tables/…`,
/// `zones/….cszsrv`).
pub fn build(extra_files: &[(&str, &str)]) -> SyntheticRelease {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    let limits = Limits::default();
    let store = BlobStore::new(&root, limits);

    let mut files: BTreeMap<String, Vec<u8>> = cs_testdata::build_files().unwrap();
    files.extend(
        extra_files
            .iter()
            .map(|&(id, data)| (id.to_owned(), data.as_bytes().to_vec())),
    );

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
        zone_bytes(),
    ));
    assets.push((
        "terrain/synthetic.csterrain".parse().unwrap(),
        AssetKind::Terrain,
        Role::Both,
        terrain_bytes(),
    ));

    let mut builder = PackageBuilder::new(&store, "test.synthetic".parse().unwrap(), Version::new(1, 0, 0));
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
    SyntheticRelease { _dir: dir, root }
}
