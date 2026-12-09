//! Synthetic release and accounts for the loopback limits tests.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::num::NonZeroU64;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_bot::BotTls;
use cs_formats::table::NoResolver;
use cs_formats::table::source::{SourceFormat, SourceOptions, compile_format};
use cs_formats::{admitted, terrain, zone};
use cs_pack_core::{
    AssetKind, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, ReleaseIdentity,
    ReleaseManifest, ReleasePackage, Role,
};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::{PROFILE_API, Profile, compiled_table_id};
use cs_server::config::ServerConfig;
use cs_storage::{CharacterState, NewCharacter, SqliteStorage, Storage, password};
use rcgen::PublicKeyData;
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

pub const HOST: &str = "limits.synthetic.test";
pub const REALM: &str = "limits-test";
pub const PASSWORD: &str = "synthetic account password";

pub fn fixture(settings: &[&str], extra_toml: &str) -> (TempDir, ServerConfig, BotTls) {
    let (temp, config, tls, _pin) = fixture_with_pin(settings, extra_toml);
    (temp, config, tls)
}

/// As [`fixture`], with the base64 SHA-256 pin of the server's key, for clients that are not a
/// [`BotTls`] (a forwarder's stand-in, `cs_net::testing`).
pub fn fixture_with_pin(settings: &[&str], extra_toml: &str) -> (TempDir, ServerConfig, BotTls, String) {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_release(root);
    let identity = rcgen::generate_simple_self_signed(vec![HOST.into()]).unwrap();
    fs::write(root.join("server.crt"), identity.cert.pem()).unwrap();
    fs::write(root.join("server.key"), identity.signing_key.serialize_pem()).unwrap();
    let public_key = identity.signing_key.subject_public_key_info();
    let hash = ring::digest::digest(&ring::digest::SHA256, &public_key);
    let pin = STANDARD.encode(hash.as_ref());
    let config_path = root.join("server.toml");
    fs::write(
        &config_path,
        format!(
            "[login]\nport = 0\nargon2_iterations = 1\n\
         [world]\nport = 0\n\
         [tls]\ncert = 'server.crt'\nkey_file = 'server.key'\n\
         [storage]\npath = 'limits.sqlite'\n\
         [content]\npath = '.'\nrealm = '{REALM}'\n{extra_toml}"
        ),
    )
    .unwrap();
    let overrides: Vec<_> = settings.iter().map(OsStr::new).collect();
    let config = ServerConfig::load_with_env(Some(&config_path), &BTreeMap::new(), &overrides).unwrap();
    let tls = BotTls::pinned(&[&pin]).unwrap();
    (temp, config, tls, pin)
}

pub fn seed(config: &ServerConfig, accounts: &[&str]) {
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
    for name in accounts {
        let account = db.create_account(name, &hash).unwrap();
        db.create_character(&NewCharacter {
            account_id: account.id,
            world: 1,
            slot: 0,
            name: format!("{name}Hero"),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            // Alive: a character saved at hp 0 enters dead and is sent `Death` (WLD-096, Q-1474).
            state: CharacterState {
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap();
    }
}

fn write_release(root: &Path) {
    let (zone, floor) = flat_map();
    let limits = Limits::default();
    let store = BlobStore::new(root, limits);
    let mut package = PackageBuilder::new(&store, "test.limits".parse().unwrap(), Version::new(1, 0, 0));
    package.set_profile_api(Some(PROFILE_API.major));
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    let zones = compile_format(
        profile.tables().schema("zones").unwrap(),
        "zones.toml",
        include_bytes!("../../../cs-testdata/fixtures/world/zones.toml"),
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    add(
        &mut package,
        &compiled_table_id("zones"),
        AssetKind::Table,
        Role::Both,
        &zones.bytes,
    );
    for (path, bytes) in [
        (
            "zones/synthetic.cszsrv",
            include_bytes!("../../../cs-testdata/fixtures/world/synthetic.cszsrv").as_slice(),
        ),
        (
            "zones/synthetic-second.cszsrv",
            include_bytes!("../../../cs-testdata/fixtures/world/synthetic-second.cszsrv").as_slice(),
        ),
    ] {
        add(&mut package, path, AssetKind::Zone, Role::Server, bytes);
    }
    add(
        &mut package,
        "zones/synthetic.cszone",
        AssetKind::Zone,
        Role::Both,
        &zone,
    );
    add(
        &mut package,
        "terrain/synthetic.csterrain",
        AssetKind::Terrain,
        Role::Both,
        &floor,
    );
    let (manifest, manifest_hash) = package.build().unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: REALM.parse().unwrap(),
            channel: Channel::default(),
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
    fs::create_dir(&channels).unwrap();
    fs::write(
        channels.join("live.release"),
        release.encode_zstd(&limits).unwrap(),
    )
    .unwrap();
}

fn add<'a>(package: &mut PackageBuilder<'a>, path: &str, kind: AssetKind, role: Role, bytes: &'a [u8]) {
    package
        .add_asset(PackageAsset {
            id: path.parse().unwrap(),
            kind,
            format: admitted::current(kind.as_str()).unwrap(),
            role,
            bytes,
            already_compressed: false,
        })
        .unwrap();
}

fn flat_map() -> (Vec<u8>, Vec<u8>) {
    let cell_types = vec![zone::CellType::Normal];
    let lists = zone::GridLists::from_lists(&cell_types, 1, [Vec::<u32>::new()]).unwrap();
    let zone = zone::Zone {
        header: zone::Header {
            grid_origin: [0.0, 0.0],
            sub_cell_size: 4.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
            map_min: [0.0, 0.0],
            map_max: [128.0, 128.0],
            ray_top: 256.0,
            terrain: "terrain/synthetic.csterrain".into(),
        },
        grid: zone::Grid { cell_types, lists },
        shapes: vec![],
        objects: vec![],
        object_effects: vec![],
        faces: vec![],
        arrival: None,
        areas: vec![],
        sound_sets: vec![],
        sound_areas: vec![],
        lights: vec![],
        flags: vec![],
        birds: vec![],
    };
    let floor = terrain::Terrain {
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
    };
    (zone.to_bytes().unwrap(), terrain::write(&floor).unwrap())
}
