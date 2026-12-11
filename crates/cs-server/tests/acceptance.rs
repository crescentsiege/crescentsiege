//! Acceptance tests for `cs-server` (T-SRV-01, T-ARCH-06, T-SRV-02, T-ACC-03).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_formats::table::source::{SourceFormat, SourceOptions, compile_format};
use cs_formats::table::{NoResolver, Table};
use cs_formats::zone::{CellType, Grid, GridLists, Header as ZoneHeader, Zone};
use cs_formats::{admitted, terrain};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, Channel, ClientVersions, FolderRules, Limits, PackageAsset,
    PackageBuilder, ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, sign_release,
};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::{MemorySource, PROFILE_API, Profile};
use cs_server::config::ServerConfig;
use cs_server::content;
use cs_server::server::Server;
use cs_storage::{
    AccountId, CharacterRetentionConfig, CharacterState, Clock, GmLevel, ManualClock, NewCharacter,
    SECS_PER_DAY, SqliteStorage, Storage, StorageConfig, password,
};
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

#[path = "support/network.rs"]
mod network_support;
#[path = "support/test_process.rs"]
mod test_process;
#[path = "support/waits.rs"]
mod waits;
use waits::{QUIET, WAIT};

#[path = "chat_gm/network.rs"]
mod chat_gm_network;
// Q-1721: the declared argument order of the notices the moderation drill checks.
#[allow(dead_code)]
#[path = "support/declared_args.rs"]
mod declared_args;
#[path = "playability/mod.rs"]
mod playability;
#[path = "playability/rules.rs"]
mod playability_rules;
#[path = "server_data/mod.rs"]
mod server_data;

#[path = "login/network.rs"]
mod login_network;

// Spec 45 through a TCP forwarder's PROXY v2 headers (T-LIM-01, LIM-003, LIM-010, ACC-004).
#[cfg(feature = "test-hooks")]
#[allow(dead_code)]
#[path = "support/limits_fixture.rs"]
mod limits_fixture;
#[cfg(feature = "test-hooks")]
#[path = "limits/forwarder.rs"]
mod limits_forwarder;

#[cfg(feature = "test-hooks")]
#[path = "zone/m6_exit.rs"]
mod m6_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/m8_exit/mod.rs"]
mod m8_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/m9_exit/mod.rs"]
mod m9_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/speed_cast.rs"]
mod speed_cast;

#[cfg(feature = "test-hooks")]
#[path = "zone/m10_exit/mod.rs"]
mod m10_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/m11_exit/mod.rs"]
mod m11_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/m12_exit/mod.rs"]
mod m12_exit;

#[cfg(feature = "test-hooks")]
#[path = "zone/m13_exit/mod.rs"]
mod m13_exit;

#[path = "zone/familiars.rs"]
mod familiars;
#[path = "zone/skill_requests.rs"]
mod skill_requests;
#[path = "world/network.rs"]
mod world_network;
#[path = "zone/network.rs"]
mod zone_network;

// T-SRV-03 and SRV-030 through SRV-032 use a real process, Unix signals and sockets.
#[cfg(unix)]
#[path = "ops/network.rs"]
mod ops_network;
// OPS-030, OPS-031, SRV-002, SRV-003 and SRV-031 drills: the real binary behind a PROXY v2 forwarder.
#[cfg(unix)]
#[path = "ops/drills.rs"]
mod ops_drills;

const BIN: &str = env!("CARGO_BIN_EXE_cs-server");
const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";
const TEST_REALM: &str = "synthetic-test";

#[derive(Default)]
struct ReleaseOverrides<'a> {
    realm: Option<&'static str>,
    channel: Option<&'static str>,
    release_number: Option<NonZeroU64>,
    omit_profile: bool,
    profile_manifest: Option<String>,
    package_profile_api: Option<u32>,
    omit_profile_declaration: bool,
    zone_rows: Option<String>,
    profile_values: Option<(&'static str, &'a str)>,
    blocked_name: Option<&'static str>,
    omit_assets: Vec<&'static str>,
    replace_assets: BTreeMap<&'static str, Vec<u8>>,
    extra_files: BTreeMap<&'static str, &'a str>,
    extra_assets: BTreeMap<&'static str, (AssetKind, Role, Vec<u8>)>,
    table_parts: Vec<&'static str>,
    asset_roles: BTreeMap<&'static str, Role>,
    delete_blob_for_asset: Option<&'static str>,
    sign_with_realm_file: bool,
    signing_key: Option<&'a SecretKey>,
}

struct BuiltRelease {
    _dir: TempDir,
    root: PathBuf,
    realm_file: Option<PathBuf>,
}

#[cfg(any(feature = "test-hooks", unix))]
impl BuiltRelease {
    fn replace_content(&self, replacement: &Self) {
        fn copy_tree(source: &Path, target: &Path) {
            if source.is_dir() {
                fs::create_dir_all(target).unwrap();
                for entry in fs::read_dir(source).unwrap() {
                    let entry = entry.unwrap();
                    copy_tree(&entry.path(), &target.join(entry.file_name()));
                }
            } else {
                fs::copy(source, target).unwrap();
            }
        }

        for directory in ["channels", "blobs"] {
            copy_tree(&replacement.root.join(directory), &self.root.join(directory));
        }
    }
}

fn minimal_valid_zone_bytes() -> Vec<u8> {
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [Vec::<u32>::new()]).unwrap();
    let zone = Zone {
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
    };
    zone.to_bytes().unwrap()
}

/// Builds a packaged release from `cs-testdata`'s synthetic package (`test.synthetic`).
fn build_synthetic_release(overrides: ReleaseOverrides<'_>) -> BuiltRelease {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    let limits = Limits::default();
    let store = BlobStore::new(&root, limits);

    let mut files = cs_testdata::build_files().unwrap();
    if let Some(rows) = &overrides.zone_rows {
        files.insert("tables/zones.toml".into(), rows.as_bytes().to_vec());
    }
    if let Some(word) = overrides.blocked_name {
        files.insert(
            "tables/name_filter.toml".into(),
            format!("[[row]]\nword = {word:?}\n").into_bytes(),
        );
    }
    if let Some((file, values)) = overrides.profile_values {
        files.insert(format!("profile/{file}.toml"), values.as_bytes().to_vec());
        let manifest = files.get_mut("profile/profile.toml").unwrap();
        let text = std::str::from_utf8(manifest)
            .unwrap()
            .replace("values = [\"looks\"]", &format!("values = [\"looks\", {file:?}]"));
        *manifest = text.into_bytes();
    }
    files.extend(
        overrides
            .extra_files
            .iter()
            .map(|(&id, &data)| (id.to_owned(), data.as_bytes().to_vec())),
    );
    if !overrides.table_parts.is_empty() {
        let manifest = files.get_mut("profile/profile.toml").unwrap();
        let parts = format!("\ntables = {:?}\n", overrides.table_parts);
        manifest.extend(parts.as_bytes());
    }
    let rules = FolderRules::default();

    // Load the synthetic profile in memory so we can compile the synthetic tables accurately.
    let mut mem = MemorySource::new();
    for (id, bytes) in &files {
        if id.starts_with("profile/") && !id.ends_with(".luau") {
            mem.insert(id, bytes.clone());
        }
    }
    let schema = profile_schema().unwrap();
    let engine_tbls = engine_tables().unwrap();
    let profile = Profile::load(&mem, &schema, &engine_tbls).unwrap();

    let mut builder = PackageBuilder::new(&store, "test.synthetic".parse().unwrap(), Version::new(1, 0, 0));
    if !overrides.omit_profile_declaration {
        builder.set_profile_api(Some(overrides.package_profile_api.unwrap_or(PROFILE_API.major)));
    }

    let mut compiled_assets: Vec<(AssetId, AssetKind, u32, Role, Vec<u8>)> = Vec::new();

    for (rel, raw_bytes) in &files {
        if rel == "package.toml"
            || rel.starts_with("world-inputs/")
            || rel.ends_with(".terrain.toml")
            || rel.ends_with(".zone.toml")
            || rel.ends_with(".png")
            || rel.ends_with(".tga")
        {
            continue;
        }
        if overrides.omit_profile && rel.starts_with("profile/") {
            continue;
        }

        let source_id: AssetId = rel.parse().unwrap();
        let Some(kind) = rules.kind_for(&source_id) else {
            continue;
        };
        let mut role = rules.role_for(&source_id);
        // PKG-034: every profile/world/ file is server data.
        if cs_server_data::profiles::is_world_file(rel) {
            role = Role::Server;
        }
        if matches!(
            rel.as_str(),
            "tables/item_looks.toml" | "tables/looks.toml" | "tables/effects.toml" | "tables/sound.toml"
        ) {
            role = Role::Client;
        }

        let (final_id, bytes) = if kind == AssetKind::Table {
            let (name, extension) = rel.strip_prefix("tables/").unwrap().rsplit_once('.').unwrap();
            let source_format = match extension {
                "csv" => SourceFormat::Csv,
                "toml" => SourceFormat::Toml,
                _ => unreachable!("unknown synthetic table source extension"),
            };
            let table_schema = profile.tables().schema(name).unwrap();
            let compiled = compile_format(
                table_schema,
                rel,
                raw_bytes,
                source_format,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap();
            let _ = Table::from_bytes_expecting(&compiled.bytes, table_schema).unwrap();
            let compiled_id: AssetId = cs_profile::compiled_table_id(name).parse().unwrap();
            (compiled_id, compiled.bytes)
        } else if rel == "profile/profile.toml" {
            let data = overrides
                .profile_manifest
                .as_ref()
                .map_or_else(|| raw_bytes.clone(), |text| text.as_bytes().to_vec());
            (source_id, data)
        } else {
            (source_id, raw_bytes.clone())
        };

        if overrides.omit_assets.contains(&final_id.as_str()) {
            continue;
        }
        let bytes = overrides
            .replace_assets
            .get(final_id.as_str())
            .cloned()
            .unwrap_or(bytes);
        if let Some(required) = final_id
            .as_str()
            .strip_prefix("tables/")
            .and_then(|name| name.strip_suffix(".cstbl"))
            .and_then(cs_profile::engine::npcs::table_role)
        {
            role = required;
        }
        role = overrides
            .asset_roles
            .get(final_id.as_str())
            .copied()
            .unwrap_or(role);
        let format = admitted::current(kind.as_str()).unwrap();
        compiled_assets.push((final_id, kind, format, role, bytes));
    }

    // Add compiled `zones/synthetic.cszone` referenced by `tables/zones.cstbl`.
    let cszone_id: AssetId = "zones/synthetic.cszone".parse().unwrap();
    if !overrides.omit_assets.contains(&cszone_id.as_str()) {
        let role = overrides
            .asset_roles
            .get(cszone_id.as_str())
            .copied()
            .unwrap_or(Role::Both);
        let cszone_bytes = overrides
            .replace_assets
            .get(cszone_id.as_str())
            .cloned()
            .unwrap_or_else(minimal_valid_zone_bytes);
        compiled_assets.push((
            cszone_id,
            AssetKind::Zone,
            admitted::current("zone").unwrap(),
            role,
            cszone_bytes,
        ));
    }

    let terrain_id = "terrain/synthetic.csterrain";
    if !overrides.omit_assets.contains(&terrain_id) {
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
        compiled_assets.push((
            terrain_id.parse().unwrap(),
            AssetKind::Terrain,
            admitted::current("terrain").unwrap(),
            Role::Both,
            overrides
                .replace_assets
                .get(terrain_id)
                .cloned()
                .unwrap_or_else(|| terrain::write(&floor).unwrap()),
        ));
    }

    for (id, (kind, role, bytes)) in overrides.extra_assets {
        compiled_assets.push((
            id.parse().unwrap(),
            kind,
            admitted::current(kind.as_str()).unwrap(),
            role,
            bytes,
        ));
    }
    for (id, kind, format, role, bytes) in &compiled_assets {
        builder
            .add_asset(PackageAsset {
                id: id.clone(),
                kind: *kind,
                format: *format,
                role: *role,
                bytes,
                already_compressed: false,
            })
            .unwrap();
    }

    let (manifest, manifest_hash) = builder.build().unwrap();
    let realm_name = overrides.realm.unwrap_or(TEST_REALM);
    let channel: Channel = overrides.channel.unwrap_or("live").parse().unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: realm_name.parse().unwrap(),
            channel: channel.clone(),
            release: overrides.release_number.unwrap_or(NonZeroU64::MIN),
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
    let release_frame = release.encode_zstd(&limits).unwrap();
    let channels_dir = root.join("channels");
    fs::create_dir_all(&channels_dir).unwrap();
    let release_path = channels_dir.join(format!("{channel}.release"));
    fs::write(&release_path, &release_frame).unwrap();

    let generated_key = overrides
        .sign_with_realm_file
        .then(|| SecretKey::generate().unwrap());
    let realm_file = if let Some(secret) = overrides.signing_key.or(generated_key.as_ref()) {
        let sig_bytes = sign_release(&release_frame, &[secret]).unwrap();
        fs::write(channels_dir.join(format!("{channel}.release.sig")), &sig_bytes).unwrap();
        let pubkey = secret.public_key();
        let realm_toml = format!(
            concat!(
                "id = \"{realm}\"\n",
                "name = \"Synthetic Test\"\n",
                "content_url = \"https://content.example.invalid\"\n",
                "content_keys = [{{ id = \"{key_id}\", key = \"{key_b64}\" }}]\n",
                "build_url = \"https://builds.example.invalid\"\n",
                "build_keys = []\n",
                "channel = \"{channel}\"\n",
                "[login]\n",
                "host = \"127.0.0.1\"\n",
                "port = 15100\n",
            ),
            realm = realm_name,
            channel = channel,
            key_id = pubkey.id(),
            key_b64 = STANDARD.encode(pubkey.as_bytes()),
        );
        let rf = root.join("synthetic.csrealm");
        fs::write(&rf, realm_toml).unwrap();
        Some(rf)
    } else {
        None
    };

    if let Some(asset_id) = overrides.delete_blob_for_asset {
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == asset_id)
            .expect("asset entry must exist to delete blob");
        fs::remove_file(store.blob_path(entry.hash)).unwrap();
    }

    BuiltRelease {
        _dir: dir,
        root,
        realm_file,
    }
}

fn write_server_config(
    dir: &Path,
    release: &BuiltRelease,
    db_path: &Path,
    extra_toml: &str,
) -> (PathBuf, PathBuf) {
    let key_path = dir.join("server.key");
    login_network::write_identity(dir);

    let realm_file_line = release.realm_file.as_ref().map_or_else(String::new, |rf| {
        format!("realm_file = {:?}\n", rf.to_string_lossy())
    });

    let toml = format!(
        concat!(
            "[login]\n",
            "address = \"127.0.0.1\"\n",
            "port = 0\n",
            "argon2_memory_kib = 19456\n",
            "argon2_iterations = 1\n",
            "\n",
            "[world]\n",
            "id = 1\n",
            "name = \"Synthetic World\"\n",
            "address = \"127.0.0.1\"\n",
            "port = 0\n",
            "capacity = 1000\n",
            "status = \"open\"\n",
            "\n",
            "[tls]\n",
            "cert = \"server.crt\"\n",
            "key_file = \"server.key\"\n",
            "\n",
            "[content]\n",
            "path = {content:?}\n",
            "realm = {realm:?}\n",
            "channel = \"live\"\n",
            "{realm_file_line}",
            "\n",
            "[storage]\n",
            "path = {db:?}\n",
            "\n",
            "[log]\n",
            "level = \"info\"\n",
            "console = true\n",
            "{extra}\n",
        ),
        content = release.root.to_string_lossy(),
        realm = TEST_REALM,
        realm_file_line = realm_file_line,
        db = db_path.to_string_lossy(),
        extra = extra_toml,
    );
    let cfg_path = dir.join("server.toml");
    fs::write(&cfg_path, toml).unwrap();
    (cfg_path, key_path)
}

/// `cs-server` with none of the test runner's environment, so no variable of the runner's
/// changes what the command does. On Windows the system's own location stays: without
/// `SystemRoot`, Winsock cannot load its providers and every socket fails (WSAEPROVIDERFAILEDINIT),
/// which no operator's environment lacks.
fn cmd_with_clean_env() -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env_clear();
    #[cfg(windows)]
    for name in ["SystemRoot", "SystemDrive", "windir", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

// ============================================================================
// T-SRV-01 (SRV-001, SRV-004, ARCH-003, ARCH-043, PKG-040, PKG-072)
// ============================================================================

#[cfg(unix)]
#[test]
fn t_srv_01_valid_synthetic_release_starts_and_exits_on_sigterm() {
    let release = build_synthetic_release(ReleaseOverrides {
        sign_with_realm_file: true,
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db_path = work.path().join("server.sqlite");
    let (cfg_path, _) = write_server_config(work.path(), &release, &db_path, "");

    // 1. Library-level start with in-memory storage (ARCH-003) and synthetic release.
    let cfg = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
    let server = Server::start_in_memory(cfg).unwrap();
    assert_eq!(server.content().hosted_zones.len(), 2);
    assert!(server.content().hosted_zones.contains_key(&1));
    assert!(server.content().hosted_zones.contains_key(&2));
    assert_eq!(server.content().release_identity().realm.as_str(), TEST_REALM);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(server.run_until(async {})).unwrap();

    // 2. Binary-level `cs-server run --config <file>` reaches the wait and exits 0 on SIGTERM.
    let ready_path = cfg_path.with_file_name("server.ready");
    let mut child = cmd_with_clean_env()
        .args(["run", "--config"])
        .arg(&cfg_path)
        .arg("--ready-file")
        .arg(&ready_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait for the ready file: the server writes it only after its SIGTERM handler is installed
    // (engine#5: a fixed sleep raced the handler under load).
    let deadline = Instant::now() + WAIT;
    while !ready_path.exists() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            let output = child.wait_with_output().unwrap();
            panic!(
                "cs-server exited prematurely with {status}: stderr={}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !ready_path.exists() {
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!(
            "server did not become ready: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(db_path.exists(), "storage must be open once the server is ready");

    let pid = child.id().to_string();
    let kill_status = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    if !kill_status.success() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("kill -TERM failed");
    }
    let deadline = Instant::now() + WAIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "server did not exit on SIGTERM: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "expected exit 0 on SIGTERM, got {:?}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stderr.contains("cs-server ready"),
        "expected ready log line in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("cs-server stopped cleanly"),
        "expected clean shutdown log line in stderr:\n{stderr}"
    );
    assert!(!ready_path.exists(), "the ready file is removed on exit");
    let migrate = cmd_with_clean_env()
        .args(["migrate", "--db"])
        .arg(db_path)
        .output()
        .unwrap();
    assert!(
        migrate.status.success(),
        "database remained locked: {}",
        String::from_utf8_lossy(&migrate.stderr)
    );
}

fn assert_rejected_by_check_and_run(release: &BuiltRelease, expected: &[&str]) {
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg_path, _) = write_server_config(work.path(), release, &db, "");
    for command in ["check-content", "run"] {
        let out = cmd_with_clean_env()
            .args([command, "--config"])
            .arg(&cfg_path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{command} succeeded for an invalid release"
        );
        for text in expected {
            assert!(
                stdout.contains(text) || stderr.contains(text),
                "{command} omitted {text:?}: stdout={stdout} stderr={stderr}"
            );
        }
        assert!(!db.exists(), "{command} created storage for an invalid release");
    }
}

#[test]
fn ops_012_opens_signed_release_directory_and_rejects_invalid_content() {
    let release = build_synthetic_release(ReleaseOverrides {
        realm: Some("another-realm"),
        channel: Some("staging"),
        sign_with_realm_file: true,
        ..Default::default()
    });
    let dir = release.root.join("operator");
    fs::create_dir(&dir).unwrap();
    let db = dir.join("server.sqlite");
    let (config, _) = write_server_config(&dir, &release, &db, "");
    let toml = fs::read_to_string(&config).unwrap();
    let toml = toml
        .lines()
        .filter(|line| !line.starts_with("realm_file = "))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "[content]\n",
            "[content]\nrelease_dir = \"..\"\nrealm_file = \"../synthetic.csrealm\"\n",
        );
    fs::write(&config, &toml).unwrap();
    let cfg = ServerConfig::load(Some(&config), &[]).unwrap();
    let server = Server::start_in_memory(cfg).unwrap();
    let identity = server.content().release_identity();
    assert_eq!(identity.realm.as_str(), "another-realm");
    assert_eq!(identity.channel.as_str(), "staging");
    assert!(!release.root.join("history.json").exists());
    let checked = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert!(checked.status.success(), "{checked:?}");

    let sig = release.root.join("channels/staging.release.sig");
    let signature = fs::read(&sig).unwrap();
    fs::write(&sig, b"{}").unwrap();
    let refused = cmd_with_clean_env()
        .args(["run", "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("verification"));
    assert!(!db.exists());
    fs::write(sig, signature).unwrap();

    let realm_file = release.realm_file.unwrap();
    let realm = fs::read_to_string(&realm_file).unwrap();
    fs::write(&realm_file, realm.replace("another-realm", "different-realm")).unwrap();
    let cfg = ServerConfig::load(Some(&config), &[]).unwrap();
    assert!(matches!(
        content::load_content(&cfg.content),
        Err(content::ContentError::RealmMismatch { .. })
    ));
    fs::write(
        &config,
        toml.replace("realm_file = \"../synthetic.csrealm\"\n", ""),
    )
    .unwrap();
    let error = ServerConfig::load(Some(&config), &[]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("release_dir requires content.realm_file")
    );
}

#[test]
fn t_srv_01_refuses_missing_profile_declaration() {
    for omit_profile in [false, true] {
        let release = build_synthetic_release(ReleaseOverrides {
            omit_profile,
            omit_profile_declaration: true,
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &["package profile_api is missing"]);
    }
}

#[test]
fn t_srv_01_accepts_declared_empty_profile() {
    let release = build_synthetic_release(ReleaseOverrides {
        omit_profile: true,
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg_path, _) = write_server_config(work.path(), &release, &db, "");
    let cfg = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
    let report = content::check_content(&cfg.content).unwrap();
    assert!(report.is_ok());
    assert!(report.warnings.is_empty());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let server = Server::start(cfg).await.unwrap();
        assert!(server.content().profile.manifest().is_none());
        assert_eq!(
            server.content().retention_config(),
            CharacterRetentionConfig::default()
        );
        assert_eq!(server.content().hosted_zones.len(), 2);
        let data = &server.content().server_data;
        assert!(data.templates().is_none());
        assert!(data.combat().is_none());
        assert!(data.respawn_points().is_none());
        assert!(data.levels().is_none());
        assert_eq!(data.spawns(1).count(), 0);
        assert!(data.walk_grid(1).is_none());
        server.run_until(async {}).await.unwrap();
    });
    assert!(db.is_file());
}

#[test]
fn t_srv_01_refuses_unsupported_profile_api_versions() {
    for (manifest_api, pkg_api, omit_profile) in [
        (Some("2.0"), None, false),
        (Some("1.99"), None, false),
        (None, Some(2), false),
        (None, Some(2), true),
    ] {
        let profile_manifest = manifest_api.map(|api| {
            format!(
                "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"{api}\"\n[parts]\nvalues = [\"looks\"]\n"
            )
        });
        let release = build_synthetic_release(ReleaseOverrides {
            profile_manifest,
            package_profile_api: pkg_api,
            omit_profile,
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &["profile API"]);
    }
}

#[test]
fn t_srv_01_refuses_realm_mismatch() {
    for sign_with_realm_file in [false, true] {
        let release = build_synthetic_release(ReleaseOverrides {
            realm: Some("other-realm"),
            sign_with_realm_file,
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &["other-realm", TEST_REALM]);
    }
}

#[test]
fn t_srv_01_refuses_missing_server_and_both_assets() {
    for id in ["zones/synthetic-second.cszsrv", "terrain/synthetic.csterrain"] {
        let release = build_synthetic_release(ReleaseOverrides {
            delete_blob_for_asset: Some(id),
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &[id]);
    }
    let release = build_synthetic_release(ReleaseOverrides {
        omit_assets: vec!["zones/synthetic.cszsrv"],
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &["column server: missing asset zones/synthetic.cszsrv"]);

    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", b"invalid both-role zone".to_vec())]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &["zones/synthetic.cszone:"]);
}

fn zone_rows() -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn t_srv_01_validates_zone_id_range() {
    let tables = engine_tables().unwrap();
    let schema = profile_schema().unwrap();
    let profile = Profile::defaults(&schema, &tables);
    let mut bytes = compile_format(
        profile.tables().schema("zones").unwrap(),
        "zones.toml",
        zone_rows().as_bytes(),
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes;
    // CSTBL v1 stores the column index offset at byte 64 and each column's data offset
    // 16 bytes into its index entry. The first column is the u32 zone ID.
    let column_index = u32::from_le_bytes(bytes[64..68].try_into().unwrap()) as usize;
    let id_data =
        u32::from_le_bytes(bytes[column_index + 16..column_index + 20].try_into().unwrap()) as usize;
    bytes[id_data + 4..id_data + 8].copy_from_slice(&65536u32.to_le_bytes());
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("tables/zones.cstbl", bytes)]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &["tables/zones.cstbl", "65536 is outside 1 to 65535"]);
}

#[test]
fn t_srv_01_requires_a_hosted_zone() {
    let rows = zone_rows()
        .lines()
        .filter(|line| !line.starts_with("server ="))
        .collect::<Vec<_>>()
        .join("\n");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &["release contains no hosted zones"]);
}

#[test]
fn t_srv_01_validates_both_zone_row_asset_columns() {
    let rows = zone_rows()
        .replace(
            "zone = \"zones/synthetic.cszone\"",
            "zone = \"zones/synthetic.cszsrv\"",
        )
        .replace(
            "server = \"zones/synthetic-second.cszsrv\"",
            "server = \"zones/synthetic.cszone\"",
        );
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "row 1 column zone: expected a .cszone",
            "row 2 column server: expected a .cszsrv",
        ],
    );
}

#[tokio::test]
async fn t_srv_01_wave_b_war_settings_have_startup_parity() {
    for (values, message) in [
        (
            "[duel]\narenas=[2]",
            "duel.arenas requires two ordered duel.areas rectangles",
        ),
        (
            "[question]\ndetain={zone=2,area=[5,4,4,4]}",
            "question.detain requires a zone and an ordered rectangle",
        ),
        ("[question]\nanswer_seconds=0", "question.answer_seconds"),
        ("[report]\ncharge_max=65", "report.charge_max"),
        (
            "[[war]]\nid=1\nname='test.event'\nkind='event'\nzones=[2]\n\
             steps=[{at=2,action='gather'},{at=1,action='end'}]",
            "steps must be in time order",
        ),
        (
            "[arena]\nstadiums=1\nstadium_zones=[2]\nstands=[]",
            "arena.stands must supply one area code per stadium",
        ),
        (
            "[arena]\nstadiums=1\nstadium_zones=[2]\nstands=[8,9]",
            "arena.stands must supply one area code per stadium",
        ),
        (
            "[arena]\nstadiums=2\nstadium_zones=[2]",
            "arena.stadium_zones must supply one zone per stadium",
        ),
        (
            "[arena]\nhostility=7",
            "arena.hostility must name a hostility row",
        ),
    ] {
        let release = build_synthetic_release(ReleaseOverrides {
            // Compile the fixture tables before substituting the invalid profile values.
            profile_values: Some(("war", "")),
            replace_assets: BTreeMap::from([("profile/war.toml", values.as_bytes().to_vec())]),
            ..Default::default()
        });
        let work = TempDir::new().unwrap();
        let db = work.path().join("server.sqlite");
        let (path, _) = write_server_config(work.path(), &release, &db, "");
        let config = ServerConfig::load(Some(&path), &[]).unwrap();
        let report = content::check_content(&config.content).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|problem| problem.message.contains(message)),
            "{report:?}"
        );

        let out = cmd_with_clean_env()
            .args(["check-content", "--config"])
            .arg(path)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout
                .lines()
                .any(|line| line.starts_with("ERROR:") && line.contains(message)),
            "{stdout}"
        );
        assert!(!db.exists());

        let error = Server::start(config).await.unwrap_err();
        assert!(matches!(&error, cs_server::server::ServerError::Content(_)));
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn t_srv_01_check_content_passes_valid_and_reports_all_problems() {
    // Valid release passes via CLI.
    let valid = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let (cfg_path, _) = write_server_config(work.path(), &valid, &work.path().join("valid.sqlite"), "");
    let out = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "check-content failed on valid release:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("2 hosted zone(s), 0 problem(s)"), "{stdout}");

    // Broken release with MULTIPLE distinct problems:
    // 1. realm mismatch
    // 2. invalid `.cszsrv` syntax in `zones/synthetic.cszsrv`
    // 3. missing blob on disk for `zones/synthetic-second.cszsrv`
    let mut replace_assets = BTreeMap::new();
    replace_assets.insert(
        "zones/synthetic.cszsrv",
        b"format = 999\nnot valid toml {{{".to_vec(),
    );
    let broken = build_synthetic_release(ReleaseOverrides {
        realm: Some("wrong-realm"),
        replace_assets,
        delete_blob_for_asset: Some("zones/synthetic-second.cszsrv"),
        ..Default::default()
    });
    let (broken_cfg, _) = write_server_config(work.path(), &broken, &work.path().join("broken.sqlite"), "");
    let out = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&broken_cfg)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("wrong-realm"),
        "expected realm mismatch problem:\n{stdout}"
    );
    assert!(
        stdout.contains("zones/synthetic.cszsrv"),
        "expected corrupt cszsrv problem:\n{stdout}"
    );
    assert!(
        stdout.contains("zones/synthetic-second.cszsrv"),
        "expected missing blob problem:\n{stdout}"
    );
    let error_lines = stdout.lines().filter(|l| l.starts_with("ERROR:")).count();
    assert!(
        error_lines >= 3,
        "expected check-content to report all >=3 problems, got {error_lines}:\n{stdout}"
    );
}

const UNKNOWN_SHOP_ITEM: &str =
    "tables/shop_items.cstbl: row key (1, 0, 1), column item: unknown item number 22";

fn shop_item_number_release(key: &SecretKey, second_item: u32) -> BuiltRelease {
    let listings = format!("shop,item,page,place\n1,21,0,0\n1,{second_item},0,1\n");
    build_synthetic_release(ReleaseOverrides {
        signing_key: Some(key),
        profile_values: Some(("items", "variant_divisor = 10")),
        extra_files: BTreeMap::from([
            (
                "tables/items.toml",
                "[[row]]\nid = 20\nname = 'test.tool'\nvariant_set = 3\n",
            ),
            ("tables/item_variants.csv", "id\n31\n"),
            ("tables/shops.csv", "id,pages,page_size\n1,2,3\n"),
            ("tables/shop_items.csv", listings.as_str()),
        ]),
        asset_roles: BTreeMap::from([
            ("tables/shops.cstbl", Role::Server),
            ("tables/shop_items.cstbl", Role::Server),
        ]),
        ..Default::default()
    })
}

#[tokio::test]
async fn t_srv_01_unknown_shop_item_refused_at_startup_and_reported_once_by_check_content() {
    let key = SecretKey::generate().unwrap();
    let release = shop_item_number_release(&key, 22);
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg_path, _) = write_server_config(work.path(), &release, &db, "");
    let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();

    let error = Server::start(config).await.unwrap_err();
    let cs_server::server::ServerError::Content(content::ContentError::Validation(message)) = error else {
        panic!("{error}");
    };
    assert_eq!(message, UNKNOWN_SHOP_ITEM);
    assert!(!db.exists());

    let output = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    let problems: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("ERROR: "))
        .collect();
    assert_eq!(problems, [message.as_str()], "{stdout}");
}

#[tokio::test]
async fn t_srv_01_clan_battle_settings_have_startup_parity() {
    const INCOMPLETE_PLACEMENT: &str =
        "profile load failed (ARCH-043): clan_battle requires two distinct areas and a stands area";
    for (values, expected) in [
        ("[clan_battle]\nzones = [2]", None),
        ("[clan_battle]\nzones = [2]\nareas = [1, 2]\nstands = 3", None),
        (
            "[clan_battle]\nzones = [2]\nareas = [1, 2]",
            Some(INCOMPLETE_PLACEMENT),
        ),
        (
            "[clan_battle]\nzones = [2]\nstands = 3",
            Some(INCOMPLETE_PLACEMENT),
        ),
    ] {
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("war", values)),
            ..Default::default()
        });
        let work = TempDir::new().unwrap();
        let db = work.path().join("server.sqlite");
        let (cfg_path, _) = write_server_config(work.path(), &release, &db, "");
        let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
        let report = content::check_content(&config.content).unwrap();
        let out = cmd_with_clean_env()
            .args(["check-content", "--config"])
            .arg(cfg_path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.success(), expected.is_none(), "{out:?}");
        assert!(!db.exists());
        match expected {
            Some(message) => {
                assert!(
                    report.problems.iter().any(|problem| problem.message == message),
                    "{report:?}"
                );
                assert!(
                    stdout.lines().any(|line| line == format!("ERROR: {message}")),
                    "{stdout}"
                );
                let err = Server::start(config).await.unwrap_err();
                assert!(matches!(
                    &err,
                    cs_server::server::ServerError::Content(content::ContentError::Profile(_))
                ));
                assert_eq!(err.to_string(), message);
            }
            None => {
                assert!(report.is_ok(), "{report:?}");
                assert!(stdout.contains("0 problem(s)"), "{stdout}");
                Server::start(config)
                    .await
                    .unwrap()
                    .run_until(async {})
                    .await
                    .unwrap();
            }
        }
    }
}

#[tokio::test]
async fn t_srv_01_castle_settings_have_startup_parity_at_signed_fee_bound() {
    const WAR: &str = r#"
        [[war]]
        id = 7
        name = "war.siege"
        kind = "siege"
        zones = [2]
        max_minutes = 90
        [castle]
        assault = true
        [[castle.definitions]]
        id = 1
        name = "castle.keep"
        war = 7
        challengers = 10
        fee = 9223372036854775807
        rate_max = 20
    "#;
    for (rate, valid) in [(20, true), (21, false)] {
        let war = format!("{WAR}\nrate_default = {rate}");
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("war", &war)),
            ..Default::default()
        });
        let work = TempDir::new().unwrap();
        let db = work.path().join("server.sqlite");
        let (cfg_path, _) = write_server_config(work.path(), &release, &db, "");
        let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
        let output = cmd_with_clean_env()
            .args(["check-content", "--config"])
            .arg(cfg_path)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), valid, "{output:?}");
        assert!(!db.exists());
        if valid {
            Server::start(config)
                .await
                .unwrap()
                .run_until(async {})
                .await
                .unwrap();
        } else {
            let error = Server::start(config).await.unwrap_err().to_string();
            assert!(
                error.ends_with("castle 1: invalid rate_default or fee_step"),
                "{error}"
            );
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.lines().any(|line| line == format!("ERROR: {error}")),
                "{stdout}"
            );
        }
    }
}

#[test]
fn t_srv_01_collects_startup_settings_and_asset_problems() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
            [clan_battle]
            zones = [2]
            areas = [1, 2]
            [points]
            min = 10
            max = 1
            [board]
            sections = [{ section = 1, source = "unknown", rows = 1 }]
            [war]
            notices_file = "missing-lines.txt"
            strip_file = "invalid-strip.toml"
        "#,
        )),
        omit_assets: vec!["zones/synthetic-second.cszsrv"],
        ..Default::default()
    });
    fs::write(release.root.join("invalid-strip.toml"), "[[item]").unwrap();
    let work = TempDir::new().unwrap();
    let (cfg_path, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let out = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(cfg_path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for message in [
        "clan_battle requires two distinct areas and a stands area",
        "points.min exceeds points.max",
        "unknown board source unknown",
        "missing-lines.txt",
        "invalid-strip.toml",
        "row 2 column server: missing asset",
    ] {
        assert!(
            stdout
                .lines()
                .any(|line| line.starts_with("ERROR:") && line.contains(message)),
            "{stdout}"
        );
    }
}

#[tokio::test]
async fn t_srv_01_social_clan_and_collision_settings_have_startup_parity() {
    for (file, values, message) in [
        ("social", "[mail]\nrefuse_items = '('", "mail.refuse_items"),
        (
            "social",
            "[clans]\ntransfer_old_duty = 1",
            "invalid clan chief, join or former-chief duty, or initial tier",
        ),
        (
            "social",
            "[clans.name]\nmin_bytes = 8\nmax_bytes = 4",
            "clan name minimum exceeds maximum",
        ),
        (
            "social",
            "[clans]\ngrades = [{ points = 10, grade = 6 }]",
            "clan grade thresholds must descend and grades must fit grade_max",
        ),
        (
            "social",
            "[clans]\npoints_counter = 'unknown'",
            "unregistered clan points counter unknown",
        ),
        ("collision", "step_up = 'invalid'", "collision.step_up"),
    ] {
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some((file, values)),
            ..Default::default()
        });
        let work = TempDir::new().unwrap();
        let (cfg_path, _) =
            write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
        let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
        let report = content::check_content(&config.content).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|problem| problem.message.contains(message)),
            "{report:?}"
        );
        let err = Server::start(config).await.unwrap_err().to_string();
        assert!(err.contains(message), "{err}");
    }
}

#[tokio::test]
async fn t_srv_01_hosted_zone_starts_have_startup_parity() {
    let zone_with_bad_start =
        b"format = 1\n[start]\nposition = [9999.0, 0.0, 9999.0]\nheading = 0.0\n".to_vec();
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([
            ("zones/synthetic.cszsrv", zone_with_bad_start.clone()),
            ("zones/synthetic-second.cszsrv", zone_with_bad_start),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (cfg_path, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    for zone in [1, 2] {
        let message = format!("zone {zone} start is outside the usable terrain");
        assert!(
            report.problems.iter().any(|problem| problem.message == message),
            "{report:?}"
        );
    }
    let err = Server::start(config).await.unwrap_err().to_string();
    assert!(
        err.contains("zone 1 start is outside the usable terrain"),
        "{err}"
    );
}

#[tokio::test]
async fn t_srv_01_reports_independent_clan_and_ranking_problems() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "social",
            "[clans]\ntransfer_old_duty = 1\npoints_counter = 'unknown'\n[clans.name]\nmin_bytes = 8\nmax_bytes = 4",
        )),
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "[[row]]\nid = 1\nsubject = 'character'\nscore = 'stat.unknown'\nevery = 0",
        )]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (cfg_path, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    let first = "invalid clan chief, join or former-chief duty, or initial tier";
    for message in [
        first,
        "clan name minimum exceeds maximum",
        "ranking 1: unknown value key stat.unknown",
        "unregistered clan points counter unknown",
    ] {
        assert!(
            report
                .problems
                .iter()
                .any(|problem| problem.message.contains(message)),
            "{report:?}"
        );
    }
    let err = Server::start(config).await.unwrap_err().to_string();
    assert!(err.ends_with(first), "{err}");
}

#[tokio::test]
async fn t_srv_01_checks_release_metadata_wire_bounds() {
    const MESSAGE: &str = "release realm name or minimum client build exceeds its wire bound";
    let release = build_synthetic_release(ReleaseOverrides {
        sign_with_realm_file: true,
        ..Default::default()
    });
    let realm_file = release.realm_file.as_ref().unwrap();
    let realm = fs::read_to_string(realm_file)
        .unwrap()
        .replace("Synthetic Test", &"a".repeat(65));
    fs::write(realm_file, realm).unwrap();
    let work = TempDir::new().unwrap();
    let (cfg_path, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&cfg_path), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert!(
        report
            .problems
            .iter()
            .any(|problem| problem.message.contains(MESSAGE)),
        "{report:?}"
    );
    let err = Server::start(config).await.unwrap_err().to_string();
    assert!(err.contains(MESSAGE), "{err}");
}

#[tokio::test]
async fn t_srv_01_checks_configured_war_schedule_against_release() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let row = "{ war = 1, weekdays = [0], start = '12:00', end = '13:00' }";
    let (path, _) = write_server_config(
        work.path(),
        &release,
        &db,
        &format!("\n[war]\nschedule = {{ entries = [{row}] }}\n"),
    );
    let config = ServerConfig::load(Some(&path), &[]).unwrap();
    assert_eq!(
        config.war.schedule,
        [cs_server::config::WarSchedule::new(1, vec![0], "12:00", "13:00", vec![]).unwrap()]
    );
    let mut out = Vec::new();
    let result = cs_server::admin::run_check_content_with_war(&config.content, &config.war, &mut out);
    assert!(
        matches!(result, Err(cs_server::admin::AdminError::ContentCheckFailed(1))),
        "{result:?}"
    );
    let out = String::from_utf8(out).unwrap();
    let err = Server::start(config).await.unwrap_err().to_string();
    assert!(err.ends_with("invalid [war] schedule or UTC offset"), "{err}");
    assert!(out.lines().any(|line| line == format!("ERROR: {err}")), "{out}");

    for (entries, want) in [
        (row.replace("[0]", "[7]"), "invalid war, weekdays or warning list"),
        (row.replace("12:00", "24:00"), "invalid schedule start"),
        (vec![row; 65].join(","), "expected at most 64 entries"),
    ] {
        let (path, _) = write_server_config(
            work.path(),
            &release,
            &db,
            &format!("\n[war]\nschedule = {{ entries = [{entries}] }}\n"),
        );
        let check = cmd_with_clean_env()
            .args(["check-content", "--config"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(!check.status.success(), "{check:?}");
        let report = String::from_utf8(check.stdout).unwrap();
        assert!(
            report
                .lines()
                .any(|line| line.starts_with("ERROR:") && line.contains(want)),
            "{report}"
        );
        let config = ServerConfig::load_for_content_check(&path, &[]).unwrap();
        let error = Server::start(config).await.unwrap_err().to_string();
        assert!(error.contains(want), "{error}");
        assert!(
            ServerConfig::load(Some(&path), &[])
                .unwrap_err()
                .to_string()
                .contains(want)
        );
    }
}

#[test]
fn war_113_reads_ordered_schedule_entries_with_weekdays_and_warnings() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", "[[war]]\nid=7\nname='war.test'\nzones=[2]")),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (path, _) = write_server_config(
        work.path(),
        &release,
        &db,
        r#"
[war]
utc_offset_minutes = 540
[[war.schedule.entries]]
war = 7
weekdays = [6]
start = "23:59"
end = "00:02"
warn = [5, 2]
[[war.schedule.entries]]
war = 7
weekdays = [0]
start = "07:00"
end = "08:00"
"#,
    );
    let config = ServerConfig::load(Some(&path), &[]).unwrap();
    assert_eq!(config.war.utc_offset_minutes, 540);
    assert_eq!(
        config.war.schedule,
        [
            cs_server::config::WarSchedule::new(7, vec![6], "23:59", "00:02", vec![5, 2]).unwrap(),
            cs_server::config::WarSchedule::new(7, vec![0], "07:00", "08:00", vec![]).unwrap(),
        ]
    );
    let check = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(path)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    assert!(!db.exists());
}

#[test]
fn t_srv_01_check_content_validates_map_vote_settings_before_storage() {
    for (ballot, error) in [
        (
            "war = 7, zones = [1, 2], opens = 0, closes = 86400",
            "daily times",
        ),
        ("war = 7, zones = [1, 99], opens = 0, closes = 0", "unknown zone"),
        ("war = 99, zones = [1, 2], opens = 0, closes = 0", "unknown war"),
    ] {
        let profile = format!(
            r#"
[ruler]
map_vote = {{ {ballot} }}
[[war]]
id = 7
name = "war.test"
nations = [1]
zones = [2]
closing = [{{ at = 0, action = "end" }}]
"#
        );
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("war", &profile)),
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &["ruler.map_vote", error]);
    }
}

#[test]
fn t_srv_01_reads_the_election_schedule_inline_table() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (path, _) = write_server_config(
        work.path(),
        &release,
        &db,
        "\n[war]\nelection = { every = 'month', day = 8, time = '00:00' }\n",
    );
    let config = ServerConfig::load(Some(&path), &[]).unwrap();
    assert_eq!(
        config.war.election,
        Some(cs_server::config::ElectionSchedule::new("month", 8, "00:00").unwrap())
    );
    let out = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!db.exists());
}

#[test]
fn t_srv_01_reports_all_invalid_ruler_settings() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
[ruler]
map_vote = { war = 7, zones = [1, 2], opens = 0, closes = 86400 }
tax_max = 5
tax_default = 6
nominees = 11
[[war]]
id = 7
name = "war.test"
nations = [1]
zones = [2]
closing = [{ at = 0, action = "end" }]
"#,
        )),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (path, _) = write_server_config(
        work.path(),
        &release,
        &db,
        "\n[war]\nelection = { every = 'month', day = 29, time = '00:00' }\n",
    );
    let out = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for problem in [
        "invalid war.election recurrence or day",
        "invalid ruler.map_vote zones or daily times",
        "ruler.tax_default (6) exceeds ruler.tax_max (5)",
        "ruler.nominees (11) exceeds the ElectionReply limit of 10",
    ] {
        assert!(
            stdout
                .lines()
                .any(|line| line.starts_with("ERROR:") && line.contains(problem)),
            "{stdout}"
        );
    }
    assert!(!db.exists());

    assert!(
        ServerConfig::load(Some(&path), &[])
            .unwrap_err()
            .to_string()
            .contains("invalid war.election recurrence or day")
    );
    for (settings, problem) in [
        (
            "[ruler]\ntax_max = 5\ntax_default = 6",
            "ruler.tax_default (6) exceeds ruler.tax_max (5)",
        ),
        (
            "[ruler]\nnominees = 11",
            "ruler.nominees (11) exceeds the ElectionReply limit of 10",
        ),
    ] {
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("war", settings)),
            ..Default::default()
        });
        assert_rejected_by_check_and_run(&release, &[problem]);
    }
}

const EXTENDED_ITEMS_SCHEMA: &str = include_str!("content/items.schema.toml");

#[test]
fn t_srv_01_reports_invalid_profile_schema_with_extended_items() {
    const NPC_SCHEMA_ID: &str = "profile/tables/npc_templates.schema.toml";
    const NPC_SCHEMA: &str = include_str!("server_data/npc_templates.schema.toml");
    let invalid_schema = NPC_SCHEMA.replace(
        "name = \"type\", type = \"u8\"",
        "name = \"type\", type = \"u16\"",
    );
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/tables/items.schema.toml", EXTENDED_ITEMS_SCHEMA),
            (NPC_SCHEMA_ID, NPC_SCHEMA),
        ]),
        replace_assets: BTreeMap::from([(NPC_SCHEMA_ID, invalid_schema.into_bytes())]),
        table_parts: vec!["items", "npc_templates"],
        ..Default::default()
    });
    let expected = [
        "table `npc_templates`: engine column `type`",
        "a profile must not change the type of an engine column",
    ];
    assert_rejected_by_check_and_run(&release, &expected);

    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert!(
        report.problems.iter().any(|problem| {
            problem.message.contains(NPC_SCHEMA_ID)
                && expected.iter().all(|detail| problem.message.contains(detail))
        }),
        "{:?}",
        report.problems
    );
    assert!(
        report
            .problems
            .iter()
            .all(|problem| { !problem.to_string().contains("tables/items.cstbl") }),
        "{:?}",
        report.problems
    );
}

#[test]
fn t_srv_01_reports_unrelated_asset_with_valid_extended_items() {
    const ZONE: &str = "zones/synthetic-second.cszsrv";
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("profile/tables/items.schema.toml", EXTENDED_ITEMS_SCHEMA)]),
        table_parts: vec!["items"],
        replace_assets: BTreeMap::from([(ZONE, b"invalid server zone".to_vec())]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &[ZONE]);

    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
    assert_eq!(report.problems[0].asset.as_deref(), Some(ZONE));
}

#[test]
fn t_srv_01_reports_catalog_failure_with_earlier_asset_problem() {
    const ZONE: &str = "zones/synthetic-second.cszsrv";
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([
            (ZONE, b"invalid server zone".to_vec()),
            ("tables/items.cstbl", b"invalid compiled items".to_vec()),
        ]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(&release, &[ZONE, "table `items` (`tables/items.cstbl`)"]);
}

// ============================================================================
// T-ARCH-06 for `cs-server` (ARCH-060 to ARCH-063)
// ============================================================================

#[test]
fn t_arch_06_config_layers_validation_and_secret_redaction() {
    let work = TempDir::new().unwrap();
    let secret_sentinel = "ULTRA-SECRET-PRIVATE-KEY-9f8e7d6c";
    let key_file = work.path().join("tls.key");
    fs::write(&key_file, secret_sentinel).unwrap();

    let cfg_file = work.path().join("server.toml");
    fs::write(
        &cfg_file,
        concat!(
            "[login]\n",
            "port = 16000\n",
            "\n",
            "[world]\n",
            "port = 16001\n",
            "capacity = 2500\n",
            "\n",
            "[tls]\n",
            "cert = \"server.crt\"\n",
            "key_file = \"tls.key\"\n",
        ),
    )
    .unwrap();

    // 1. `config schema` prints declared keys without reading secret files.
    let schema_out = cmd_with_clean_env().args(["config", "schema"]).output().unwrap();
    assert!(schema_out.status.success());
    let schema_text = String::from_utf8_lossy(&schema_out.stdout);
    assert!(schema_text.contains("login.port (integer) default = 15100"));
    assert!(schema_text.contains("world.port (integer) default = 15101"));
    assert!(schema_text.contains("world.public_host (string) default = \"\""));
    assert!(schema_text.contains("world.public_port (integer) default = 0"));
    assert!(schema_text.contains("world.capacity (integer) default = 1000"));
    assert!(schema_text.contains("world.status (enum) default = \"open\""));
    assert!(schema_text.contains("tls.key_file (path)"));
    assert!(schema_text.contains("limits.max_connections (integer) default = 2000"));
    assert!(schema_text.contains("war.utc_offset_minutes (integer) default = 0"));

    // 2. `config dump` shows each layer winning in order: default < file < env < flag.
    let dump_out = cmd_with_clean_env()
        .args(["config", "dump", "--config"])
        .arg(&cfg_file)
        .env("CS_WORLD_PORT", "17001")
        .env("CS_WORLD_CAPACITY", "3000")
        .args(["--set", "world.capacity=4000"])
        .output()
        .unwrap();
    let dump = String::from_utf8_lossy(&dump_out.stdout);
    let dump_err = String::from_utf8_lossy(&dump_out.stderr);
    assert!(dump_out.status.success(), "dump failed: {dump_err}");

    // Default wins for untouched key.
    assert!(
        dump.contains("login.open_registration = false [default]"),
        "{dump}"
    );
    // File wins over default.
    assert!(dump.contains("login.port = 16000 [file "), "{dump}");
    // Environment wins over file.
    assert!(
        dump.contains("world.port = 17001 [environment CS_WORLD_PORT]"),
        "{dump}"
    );
    // Flag --set wins over environment.
    assert!(dump.contains("world.capacity = 4000 [flag --set]"), "{dump}");
    // Secret file path reference is shown, NEVER its contents (ARCH-063).
    assert!(dump.contains("tls.key_file = \"tls.key\""), "{dump}");
    assert!(
        !dump.contains(secret_sentinel),
        "secret contents leaked into config dump!"
    );
    assert!(
        !dump_err.contains(secret_sentinel),
        "secret contents leaked into stderr!"
    );

    // 3. Unknown key fails (file, env, and flag).
    let bad_file = work.path().join("unknown.toml");
    fs::write(
        &bad_file,
        "[login]\nnonexistent_key = 1\n[tls]\nkey_file = \"tls.key\"\n",
    )
    .unwrap();
    let out = cmd_with_clean_env()
        .args(["config", "dump", "--config"])
        .arg(&bad_file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown configuration key"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = cmd_with_clean_env()
        .args(["config", "dump", "--config"])
        .arg(&cfg_file)
        .env("CS_LOGIN_BOGUS", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown configuration key"));

    // 4. Out-of-range value fails.
    let out = cmd_with_clean_env()
        .args(["config", "dump", "--config"])
        .arg(&cfg_file)
        .args(["--set", "login.port=70000"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid value"));

    // 5. Inline secret value in TOML is rejected and never echoed (ARCH-063).
    let inline_secret_file = work.path().join("inline_secret.toml");
    fs::write(
        &inline_secret_file,
        format!("[tls]\nkey_file = \"-----BEGIN PRIVATE KEY-----{secret_sentinel}\"\n"),
    )
    .unwrap();
    let out = cmd_with_clean_env()
        .args(["config", "dump", "--config"])
        .arg(&inline_secret_file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err_text = String::from_utf8_lossy(&out.stderr);
    assert!(err_text.contains("tls.key_file must name a PEM file"));
    assert!(
        !err_text.contains(secret_sentinel),
        "inline secret leaked into error output!"
    );
}

// ============================================================================
// T-SRV-02 (SRV-002, CHA-004, CHA-008) & T-ACC-03 (ACC-006, ACC-007, ACC-008)
// ============================================================================

#[test]
fn t_srv_02_and_t_acc_03_all_m5_admin_commands_and_gm_audit_logging() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db_path = work.path().join("admin.sqlite");
    let log_dir = work.path().join("logs");
    let extra_log = format!("dir = {:?}\nmax_files = 100\n", log_dir.to_string_lossy());
    let (cfg_path, _) = write_server_config(work.path(), &release, &db_path, &extra_log);

    // 1. `migrate` on a fresh database (and idempotent second run).
    let out = cmd_with_clean_env()
        .args(["migrate", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "migrate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let schema_version = cs_storage::LATEST_SCHEMA_VERSION;
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!(
        "migrated database schema from version 0 to {schema_version}"
    )));

    let out2 = cmd_with_clean_env()
        .args(["migrate", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(out2.status.success());
    assert!(
        String::from_utf8_lossy(&out2.stdout).contains(&format!("up to date at version {schema_version}"))
    );

    // 2. `account create` reading password from stdin (never argv).
    let pw1 = "CorrectHorseBatteryStaple1!";
    let mut child = cmd_with_clean_env()
        .args(["account", "create", "alice", "--config"])
        .arg(&cfg_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{pw1}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "account create failed: {stderr}");
    assert!(stdout.contains("name=alice"));
    assert!(!stdout.contains(pw1) && !stderr.contains(pw1));
    assert!(!stdout.contains("$argon2") && !stderr.contains("$argon2"));

    // 3. `account create` reading password from `--password-file`.
    let pw2 = "AnotherStrongPassword2!";
    let pw_file = work.path().join("bob.pw");
    fs::write(&pw_file, format!("{pw2}\n")).unwrap();
    let out = cmd_with_clean_env()
        .args(["account", "create", "bob", "--password-file"])
        .arg(&pw_file)
        .args(["--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "account create via file failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(pw2));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(pw2));

    // Verify stored Argon2id password hash verifies against `pw1`.
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let alice = storage.get_account_with_hash_by_name("alice").unwrap().unwrap();
        assert!(password::verify(pw1, &alice.password_hash).unwrap());
        assert!(!password::verify("wrong-password", &alice.password_hash).unwrap());
    }

    // 4. `account set-password` via stdin.
    let pw1_new = "RotatedPasswordValue99!";
    let mut child = cmd_with_clean_env()
        .args(["account", "set-password", "alice", "--config"])
        .arg(&cfg_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{pw1_new}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "set-password failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(pw1_new));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(pw1_new));
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let alice = storage.get_account_with_hash_by_name("alice").unwrap().unwrap();
        assert!(!password::verify(pw1, &alice.password_hash).unwrap());
        assert!(password::verify(pw1_new, &alice.password_hash).unwrap());
    }

    // 5. `account ban` (timed with reason, then permanent) and `account unban` (ACC-006, ACC-008).
    let ban_out = cmd_with_clean_env()
        .args([
            "account",
            "ban",
            "bob",
            "--until",
            "24h",
            "--reason",
            "spamming chat",
            "--config",
        ])
        .arg(&cfg_path)
        .output()
        .unwrap();
    let ban_err = String::from_utf8_lossy(&ban_out.stderr);
    assert!(ban_out.status.success(), "ban failed: {ban_err}");
    assert!(
        ban_err.contains("account_ban") && ban_err.contains("bob"),
        "{ban_err}"
    );

    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let bob = storage.get_account_by_name("bob").unwrap().unwrap();
        let ban = bob.ban.as_ref().expect("bob should be banned");
        assert!(ban.until.is_some());
        assert_eq!(ban.reason.as_deref(), Some("spamming chat"));
    }

    // Permanent ban (no --until).
    let perm_ban = cmd_with_clean_env()
        .args(["account", "ban", "bob", "--reason", "repeat offender", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(perm_ban.status.success());
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let bob = storage.get_account_by_name("bob").unwrap().unwrap();
        let ban = bob.ban.as_ref().expect("bob should be permanently banned");
        assert_eq!(ban.until, None);
    }

    // `account list` reflects ban and never prints password hashes.
    let list_out = cmd_with_clean_env()
        .args(["account", "list", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("alice") && list_stdout.contains("bob"));
    assert!(list_stdout.contains("permanent"));
    assert!(!list_stdout.contains("$argon2"));

    // `account unban`.
    let unban_out = cmd_with_clean_env()
        .args(["account", "unban", "bob", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    let unban_err = String::from_utf8_lossy(&unban_out.stderr);
    assert!(unban_out.status.success(), "unban failed: {unban_err}");
    assert!(unban_err.contains("account_unban") && unban_err.contains("bob"));
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let bob = storage.get_account_by_name("bob").unwrap().unwrap();
        assert!(bob.ban.is_none());
    }

    // 6. T-ACC-03 (GM half): `account set-gm` levels 0..=3 work and log with account + time; level 4 fails.
    for level in [1u8, 2, 3, 0, 2] {
        let gm_out = cmd_with_clean_env()
            .args(["account", "set-gm", "alice", &level.to_string(), "--config"])
            .arg(&cfg_path)
            .output()
            .unwrap();
        let gm_err = String::from_utf8_lossy(&gm_out.stderr);
        assert!(gm_out.status.success(), "set-gm {level} failed: {gm_err}");
        assert!(
            gm_err.contains("account_set_gm")
                && gm_err.contains("alice")
                && gm_err.contains(&format!("new_level={level}")),
            "expected structured GM change audit log in stderr:\n{gm_err}"
        );
    }
    let bad_gm = cmd_with_clean_env()
        .args(["account", "set-gm", "alice", "4", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(!bad_gm.status.success(), "GM level 4 must be rejected");
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let alice = storage.get_account_by_name("alice").unwrap().unwrap();
        assert_eq!(alice.gm_level, GmLevel::GameMaster);
    }

    // Verify rotated log file also captured audit entries and contains NO passwords or hashes (ARCH-123).
    // Admin commands log under the server's prefix plus `-admin` (OPS-030, Q-1676).
    let log_file_contents: String = fs::read_dir(log_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| cs_platform::log::parse_log_file_name("cs-server-admin", name))
                .is_some()
        })
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    assert!(log_file_contents.contains("account_ban"));
    assert!(log_file_contents.contains("account_set_gm"));
    assert!(!log_file_contents.contains(pw1));
    assert!(!log_file_contents.contains(pw1_new));
    assert!(!log_file_contents.contains(pw2));
    assert!(!log_file_contents.contains("$argon2"));

    // 7. Seed characters in world 1 (default) and world 2, then test `character list | rename | move | restore`.
    let (alice_id, bob_id, char_w1_id, char_deleted_id) = {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let alice = storage.get_account_by_name("alice").unwrap().unwrap();
        let bob = storage.get_account_by_name("bob").unwrap().unwrap();
        let c1 = storage
            .create_character(&NewCharacter {
                account_id: alice.id,
                world: 1,
                slot: 0,
                name: "Vanguard".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![1, 2, 3],
                state: CharacterState {
                    zone: 1,
                    position: [10.0, 0.0, 20.0],
                    heading: 0.5,
                    ..CharacterState::default()
                },
            })
            .unwrap();
        let _c_w2 = storage
            .create_character(&NewCharacter {
                account_id: bob.id,
                world: 2,
                slot: 0,
                name: "OtherWorldHero".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState::default(),
            })
            .unwrap();
        let c_del = storage
            .create_character(&NewCharacter {
                account_id: alice.id,
                world: 1,
                slot: 1,
                name: "FallenHero".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState::default(),
            })
            .unwrap();
        storage.delete_character(c_del.id).unwrap();
        (alice.id, bob.id, c1.id, c_del.id)
    };

    // `character list` defaults to first configured world (world 1) and hides deleted.
    let clist = cmd_with_clean_env()
        .args(["character", "list", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(clist.status.success());
    let clist_out = String::from_utf8_lossy(&clist.stdout);
    assert!(clist_out.contains("Vanguard"), "{clist_out}");
    assert!(!clist_out.contains("OtherWorldHero"), "{clist_out}");
    assert!(!clist_out.contains("FallenHero"), "{clist_out}");

    // `character list --world 2` shows world 2.
    let clist_w2 = cmd_with_clean_env()
        .args(["character", "list", "--world", "2", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(clist_w2.status.success());
    let clist_w2_out = String::from_utf8_lossy(&clist_w2.stdout);
    assert!(clist_w2_out.contains("OtherWorldHero"));
    assert!(!clist_w2_out.contains("Vanguard"));

    // `character list --all-worlds --include-deleted` shows all 3.
    let clist_all = cmd_with_clean_env()
        .args([
            "character",
            "list",
            "--all-worlds",
            "--include-deleted",
            "--config",
        ])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(clist_all.status.success());
    let clist_all_out = String::from_utf8_lossy(&clist_all.stdout);
    assert!(clist_all_out.contains("Vanguard"));
    assert!(clist_all_out.contains("OtherWorldHero"));
    assert!(clist_all_out.contains("FallenHero"));

    // `character rename` follows CHA-008 (updates name and holds old name).
    let ren = cmd_with_clean_env()
        .args(["character", "rename", "Vanguard", "Paladin", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(
        ren.status.success(),
        "rename failed: {}",
        String::from_utf8_lossy(&ren.stderr)
    );
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let ch = storage.load_character(char_w1_id).unwrap().unwrap();
        assert_eq!(ch.name, "Paladin");

        // CHA-008: old name "Vanguard" is held so another character in world 1 cannot claim it.
        let err = storage
            .create_character(&NewCharacter {
                account_id: bob_id,
                world: 1,
                slot: 0,
                name: "vanguard".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState::default(),
            })
            .unwrap_err();
        assert!(
            matches!(err, cs_storage::StorageError::CharacterNameHeld { world: 1, .. }),
            "expected old name hold per CHA-008, got {err:?}"
        );
    }

    // `character move` sets zone, position (including negative coords in bounds) and heading.
    let mv = cmd_with_clean_env()
        .args([
            "character",
            "move",
            "Paladin",
            "--zone",
            "2",
            "--x",
            "-12.5",
            "--y",
            "3.25",
            "--z",
            "44.0",
            "--heading",
            "1.5",
            "--config",
        ])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(
        mv.status.success(),
        "move failed: {}",
        String::from_utf8_lossy(&mv.stderr)
    );
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let ch = storage.load_character(char_w1_id).unwrap().unwrap();
        assert_eq!(ch.state.zone, 2);
        assert_eq!(ch.state.position, [-12.5, 3.25, 44.0]);
        assert_eq!(ch.state.heading, 1.5);
    }

    // `character restore` recovers a soft-deleted character within `purge_days` (CHA-004).
    let rest = cmd_with_clean_env()
        .args(["character", "restore", "FallenHero", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    assert!(
        rest.status.success(),
        "restore failed: {}",
        String::from_utf8_lossy(&rest.stderr)
    );
    {
        let storage = SqliteStorage::open_default(&db_path).unwrap();
        let ch = storage.load_character(char_deleted_id).unwrap().unwrap();
        assert!(!ch.is_deleted());
        assert_eq!(ch.slot, Some(1));
        assert_eq!(ch.account_id, Some(alice_id));
    }

    // Verify expired deleted character past `purge_days` is refused by `character restore`.
    let expired_db = work.path().join("expired.sqlite");
    {
        let old_clock = Arc::new(ManualClock::new(1_000_000));
        let storage = SqliteStorage::open(
            &expired_db,
            StorageConfig {
                retention: CharacterRetentionConfig {
                    name_hold_days: 7,
                    purge_days: 30,
                },
                ..StorageConfig::default()
            },
            Arc::clone(&old_clock) as Arc<dyn Clock>,
        )
        .unwrap();
        let hash = password::hash(
            "ValidPass123!",
            &cs_storage::PasswordHashConfig {
                memory_kib: 1024,
                iterations: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let acc = storage.create_account("charlie", &hash).unwrap();
        let ch = storage
            .create_character(&NewCharacter {
                account_id: acc.id,
                world: 1,
                slot: 0,
                name: "AncientHero".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState::default(),
            })
            .unwrap();
        // Deleted at Unix time 1_000_000 (1970-01-12), far older than 30 days ago today!
        let outcome = storage.delete_character(ch.id).unwrap();
        assert!(outcome.deleted_at + 30 * SECS_PER_DAY < cs_storage::SystemClock.now_unix_secs());
    }
    let rest_expired = cmd_with_clean_env()
        .args(["character", "restore", "AncientHero", "--config"])
        .arg(&cfg_path)
        .arg("--db")
        .arg(&expired_db)
        .output()
        .unwrap();
    assert!(!rest_expired.status.success());
    assert!(
        String::from_utf8_lossy(&rest_expired.stderr).contains("purge window has expired"),
        "{}",
        String::from_utf8_lossy(&rest_expired.stderr)
    );

    // The mall command requires an explicit account (MCS-063).
    let out = cmd_with_clean_env().args(["mall", "show"]).output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("<ACCOUNT>"), "{stderr}");

    // Silence unused AccountId binding warning if not needed elsewhere.
    let _ = AccountId::from(1);
}

#[test]
fn t_srv_02_and_t_acc_03_validation_and_redaction_edge_cases() {
    let work = TempDir::new().unwrap();
    let db_path = work.path().join("edge.sqlite");
    assert!(
        cmd_with_clean_env()
            .args(["migrate", "--db"])
            .arg(&db_path)
            .output()
            .unwrap()
            .status
            .success()
    );

    // 1. Passing password on argv (`--password`) is rejected by CLI parser (SRV-002).
    let out = cmd_with_clean_env()
        .args([
            "account",
            "create",
            "alice",
            "--password",
            "SecretPass123!",
            "--db",
        ])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unexpected argument '--password'"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Too-short password fails ACC-001 validation and never echoes the password (ARCH-123).
    let short_pw = "tiny12";
    let mut child = cmd_with_clean_env()
        .args(["account", "create", "alice", "--db"])
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{short_pw}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("password length"), "{stderr}");
    assert!(!stderr.contains(short_pw), "short password leaked in error!");

    // 3. Create valid account and verify RFC 3339 ban `--until` works and past `--until` fails.
    let mut child = cmd_with_clean_env()
        .args(["account", "create", "alice", "--db"])
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"ValidPassword123!\n")
        .unwrap();
    assert!(child.wait_with_output().unwrap().status.success());

    let past_ban = cmd_with_clean_env()
        .args([
            "account",
            "ban",
            "alice",
            "--until",
            "2020-01-01T00:00:00Z",
            "--db",
        ])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!past_ban.status.success());
    assert!(String::from_utf8_lossy(&past_ban.stderr).contains("must be in the future"));

    let future_ban = cmd_with_clean_env()
        .args([
            "account",
            "ban",
            "alice",
            "--until",
            "2099-01-01T00:00:00Z",
            "--reason",
            "scheduled review",
            "--db",
        ])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(
        future_ban.status.success(),
        "{}",
        String::from_utf8_lossy(&future_ban.stderr)
    );

    // 4. Cross-key config validation rejects inverted min/max ranges and inline PEM in tls.cert.
    let key_file = work.path().join("k.pem");
    fs::write(&key_file, b"secret").unwrap();
    let bad_cfg = work.path().join("bad_range.toml");
    fs::write(
        &bad_cfg,
        "[login]\naccount_name_min_chars = 15\naccount_name_max_chars = 5\n[tls]\nkey_file = \"k.pem\"\n",
    )
    .unwrap();
    assert!(ServerConfig::load(Some(&bad_cfg), &[]).is_err());

    let bad_cert_cfg = work.path().join("bad_cert.toml");
    fs::write(
        &bad_cert_cfg,
        "[tls]\ncert = \"-----BEGIN CERTIFICATE-----\"\nkey_file = \"k.pem\"\n",
    )
    .unwrap();
    assert!(ServerConfig::load(Some(&bad_cert_cfg), &[]).is_err());
}

#[test]
fn t_arch_06_dump_and_run_validate_the_same_settings() {
    let work = TempDir::new().unwrap();
    let cfg = work.path().join("server.toml");
    fs::write(&cfg, "").unwrap();
    for (overrides, diagnostic) in [
        (vec!["content.realm=Bad realm"], "content.realm"),
        (vec!["content.channel=Bad channel"], "content.channel"),
        (vec!["login.address=not-an-ip"], "login.address"),
        (vec!["world.address=127.0.0.1:1234"], "world.address"),
        (
            vec!["login.account_name_min_chars=21"],
            "login.account_name_max_chars",
        ),
        (vec!["login.password_min_bytes=129"], "login.password_max_bytes"),
        (
            vec![
                "storage.initial_retry_backoff=30s",
                "storage.max_retry_backoff=1s",
            ],
            "storage.max_retry_backoff",
        ),
        (vec!["login.argon2_memory_kib=19455"], "login.argon2_memory_kib"),
    ] {
        for command in [&["config", "dump"][..], &["run"][..]] {
            let mut cli = cmd_with_clean_env();
            cli.args(command).arg("--config").arg(&cfg);
            for value in &overrides {
                cli.args(["--set", value]);
            }
            let out = cli.output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{command:?} accepted {overrides:?}");
            assert!(stderr.contains(diagnostic), "{command:?} {overrides:?}: {stderr}");
            assert!(out.stdout.is_empty());
        }
    }

    let out = cmd_with_clean_env()
        .args([
            "config",
            "dump",
            "--set",
            "login.address=::1",
            "--set",
            "world.address=[::1]",
            "--set",
            "login.argon2_memory_kib=19456",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn t_arch_06_only_run_reads_the_tls_key_file() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg, key) = write_server_config(work.path(), &release, &db, "");
    fs::remove_file(&key).unwrap();

    for command in [
        &["config", "schema"][..],
        &["config", "dump"][..],
        &["check-content"][..],
        &["migrate"][..],
        &["account", "list"][..],
        &["character", "list"][..],
    ] {
        let out = cmd_with_clean_env()
            .args(command)
            .arg("--config")
            .arg(&cfg)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{command:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let out = cmd_with_clean_env()
        .args(["run", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not read TLS key file"));
}

#[test]
fn t_srv_02_existing_database_required_except_for_migrate_and_run() {
    let work = TempDir::new().unwrap();
    let db = work.path().join("missing.sqlite");
    for command in [
        &["account", "list"][..],
        &["account", "create", "alice"][..],
        &["account", "ban", "alice"][..],
        &["character", "list"][..],
        &["character", "rename", "Alice", "Beryl"][..],
    ] {
        let out = cmd_with_clean_env()
            .args(command)
            .arg("--db")
            .arg(&db)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{command:?}");
        assert!(
            stderr.contains("missing.sqlite") && stderr.contains("does not exist"),
            "{stderr}"
        );
        assert!(!db.exists());
    }
    let out = cmd_with_clean_env()
        .args(["migrate", "--db"])
        .arg(&db)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(db.is_file());
}

#[test]
fn t_srv_02_character_mutations_require_content() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg, _) = write_server_config(work.path(), &release, &db, "");
    SqliteStorage::open_default(&db).unwrap();
    fs::remove_file(release.root.join("channels/live.release")).unwrap();

    for command in [
        &["character", "rename", "Alice", "Beryl"][..],
        &["character", "restore", "Alice"][..],
        &[
            "character",
            "move",
            "Alice",
            "--zone",
            "1",
            "--x",
            "20",
            "--y",
            "0",
            "--z",
            "20",
        ][..],
    ] {
        for (flag, path, expected) in [
            (
                "--config",
                &cfg,
                "could not load content for this character command",
            ),
            ("--db", &db, "requires --config"),
        ] {
            let out = cmd_with_clean_env()
                .args(command)
                .arg(flag)
                .arg(path)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{command:?} {flag}");
            assert!(stderr.contains(expected), "{command:?} {flag}: {stderr}");
        }
    }

    for command in [
        &["account", "list"][..],
        &["character", "list"][..],
        &["migrate"][..],
    ] {
        for (flag, path) in [("--config", &cfg), ("--db", &db)] {
            let out = cmd_with_clean_env()
                .args(command)
                .arg(flag)
                .arg(path)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{command:?} {flag}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

fn seed_character(storage: &SqliteStorage, account: AccountId, slot: u8, name: &str) -> cs_storage::CharId {
    storage
        .create_character(&NewCharacter {
            account_id: account,
            world: 1,
            slot,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState::default(),
        })
        .unwrap()
        .id
}

#[test]
fn t_srv_02_rename_and_restore_use_profile_rules_without_loading_unrelated_assets() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("characters", "purge_days = 1\n")),
        blocked_name: Some("Admin"),
        delete_blob_for_asset: Some("zones/synthetic-second.cszsrv"),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg, _) = write_server_config(work.path(), &release, &db, "");
    {
        let clock = Arc::new(ManualClock::new(
            cs_storage::SystemClock.now_unix_secs() - 2 * SECS_PER_DAY,
        ));
        let storage = SqliteStorage::open(&db, StorageConfig::default(), clock).unwrap();
        let hash = password::hash(
            "SamplePassword!",
            &cs_storage::PasswordHashConfig {
                memory_kib: 1024,
                iterations: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let account = storage.create_account("sample", &hash).unwrap();
        seed_character(&storage, account.id, 0, "Vanguard");
        let deleted = seed_character(&storage, account.id, 1, "FallenHero");
        storage.delete_character(deleted).unwrap();
    }

    for (command, expected) in [
        (
            &["character", "rename", "Vanguard", "AdMiRaLAdMiN"][..],
            "blocked word",
        ),
        (
            &["character", "restore", "FallenHero"][..],
            "purge window has expired",
        ),
    ] {
        let out = cmd_with_clean_env()
            .args(command)
            .arg("--config")
            .arg(&cfg)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{command:?}");
        assert!(stderr.contains(expected), "{stderr}");
    }

    let out = cmd_with_clean_env()
        .args(["character", "rename", "Vanguard", "Paladin", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn t_srv_02_move_checks_hosted_zones_and_available_terrain() {
    let rows = zone_rows().replace("server = \"zones/synthetic-second.cszsrv\"", "");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows.clone()),
        ..Default::default()
    });
    let no_terrain = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        omit_assets: vec!["terrain/synthetic.csterrain"],
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db = work.path().join("server.sqlite");
    let (cfg, _) = write_server_config(work.path(), &release, &db, "");
    let character = {
        let storage = SqliteStorage::open_default(&db).unwrap();
        let hash = password::hash(
            "SamplePassword!",
            &cs_storage::PasswordHashConfig {
                memory_kib: 1024,
                iterations: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let account = storage.create_account("sample", &hash).unwrap();
        seed_character(&storage, account.id, 0, "Vanguard")
    };
    let try_move = |cfg: &Path, zone: &str, x: &str| {
        cmd_with_clean_env()
            .args([
                "character",
                "move",
                "Vanguard",
                "--zone",
                zone,
                "--x",
                x,
                "--y",
                "1",
                "--z",
                "7",
                "--config",
            ])
            .arg(cfg)
            .output()
            .unwrap()
    };
    for (zone, x, error) in [
        ("2", "7", "zone 2 is not hosted"),
        ("99", "7", "zone 99 is not hosted"),
        ("1", "200", "outside zone 1's terrain"),
        ("1", "-29", "outside zone 1's terrain"),
    ] {
        let out = try_move(&cfg, zone, x);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "move to zone {zone} at x={x} succeeded");
        assert!(stderr.contains(error), "{stderr}");
    }
    let storage = SqliteStorage::open_default(&db).unwrap();
    assert_eq!(
        storage.load_character(character).unwrap().unwrap().state,
        CharacterState::default()
    );
    let out = try_move(&cfg, "1", "-28");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        storage.load_character(character).unwrap().unwrap().state.position,
        [-28.0, 1.0, 7.0]
    );

    let (cfg, _) = write_server_config(work.path(), &no_terrain, &db, "");
    let out = try_move(&cfg, "1", "200");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn t_srv_02_invalid_utf8_password_is_rejected_without_printing_input() {
    let mut invalid = std::io::Cursor::new(b"UniquePasswordSentinel\xff\n");
    let err = cs_server::admin::read_password(None, &mut invalid).unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid argument: password input must be valid UTF-8"
    );
    assert!(!format!("{err:?}").contains("UniquePasswordSentinel"));

    let mut input = std::io::Cursor::new("  p\u{00e4}ssword  \r\nunused");
    let password = cs_server::admin::read_password(None, &mut input).unwrap();
    assert_eq!(&*password, "  p\u{00e4}ssword  ");
}

#[test]
fn t_srv_02_running_server_blocks_writes_and_releases_lock_on_exit() {
    struct RunningServer(std::process::Child);
    impl Drop for RunningServer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("live ?#.sqlite");
    #[cfg(windows)]
    let db = db.with_file_name("live #.sqlite");
    let (cfg, _) = write_server_config(work.path(), &release, &db, "");
    let ready = work.path().join("server.ready");
    let log = work.path().join("server.log");
    let mut server = RunningServer(
        cmd_with_clean_env()
            .args(["run", "--config"])
            .arg(&cfg)
            .arg("--ready-file")
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );

    let admin = |command: &[&str]| {
        cmd_with_clean_env()
            .args(command)
            .arg("--db")
            .arg(&db)
            .output()
            .unwrap()
    };
    // Wait for startup and verify the run lock before exercising the live admin commands.
    let lock = db.with_file_name(format!("{}.lock", db.file_name().unwrap().to_string_lossy()));
    let deadline = Instant::now() + WAIT;
    while !ready.is_file() {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited before it was ready: {}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        assert!(Instant::now() < deadline, "server failed to become ready");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(lock.is_file(), "ready server did not take the database run lock");
    for command in [&["account", "list"][..], &["character", "list"][..]] {
        loop {
            let mut read = cmd_with_clean_env()
                .args(command)
                .arg("--db")
                .arg(&db)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            while read.try_wait().unwrap().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            if read.try_wait().unwrap().is_none() {
                let _ = read.kill();
            }
            let output = read.wait_with_output().unwrap();
            if output.status.success() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{command:?} failed by the deadline ({:?}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    // With --db alone, write commands find the default status socket next to the database
    // and run on the server (SRV-031), which refuses them because the targets do not exist.
    for command in [
        &["account", "set-gm", "alice", "1"][..],
        &["character", "restore", "Alice"][..],
    ] {
        let out = admin(command);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{command:?}");
        // On Windows the status socket is a named pipe (SRV-031), so the command goes live there too.
        #[cfg(any(unix, windows))]
        assert!(!stderr.contains("is locked"), "{command:?} went live: {stderr}");
        #[cfg(not(any(unix, windows)))]
        assert!(
            stderr.contains("implemented for Unix and Windows only"),
            "{stderr}"
        );
    }
    // Migration never runs on a live database.
    let out = admin(&["migrate"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("is locked by a running server"), "{stderr}");
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    let out = admin(&["migrate"]);
    assert!(
        out.status.success(),
        "migration blocked after server was killed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// ARCH-093 (Q-1690): the offline admin commands never migrate. On a realm database whose
/// schema is one version older than the binary's ([`older_schema`]), every one
/// of them prints "run `cs-server migrate` first", exits 2 and leaves the file's bytes as they
/// were; `migrate` then upgrades it and the commands run.
#[test]
fn arch_093_offline_admin_commands_refuse_an_older_schema_with_exit_2() {
    let work = TempDir::new().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    older_schema(&db);
    let before = fs::read(&db).unwrap();
    let run = |command: &[&str]| {
        cmd_with_clean_env()
            .current_dir(work.path())
            .args(command)
            .arg("--db")
            .arg(&db)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for command in [
        &["account", "list"][..],
        &["account", "create", "Newcomer", "--generate-password"][..],
        &["account", "set-password", "Ashfall"][..],
        &["account", "ban", "Exile"][..],
        &["account", "unban", "Exile"][..],
        &["account", "set-gm", "Ashfall", "1"][..],
        &["character", "list"][..],
        &["character", "rename", "Ashen", "Ashby"][..],
        &[
            "character",
            "move",
            "Ashen",
            "--zone",
            "1",
            "--x",
            "7",
            "--y",
            "0",
            "--z",
            "7",
        ][..],
        &["character", "restore", "Ashen"][..],
        &["clan", "list"][..],
        &["clan", "disband", "Lanterns"][..],
        &["mail", "purge"][..],
        &["mall", "show", "Ashfall"][..],
        &["mall", "grant", "Ashfall", "5"][..],
    ] {
        let out = run(command);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{command:?}: {stderr}");
        assert!(
            stderr.ends_with("cs-server: run `cs-server migrate` first\n"),
            "{command:?}: {stderr}"
        );
        assert!(
            fs::read(&db).unwrap() == before,
            "{command:?} changed the database"
        );
    }
    let out = run(&["migrate"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = run(&["account", "list"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Writes at `db` the schema one version older than this binary's, as the previous release's
/// `migrate` left it: every migration but the last, with both version records. (Release 1's
/// fixture has the current schema, so the older one is made here.) Returns its version.
fn older_schema(db: &Path) -> u32 {
    let older = cs_storage::LATEST_SCHEMA_VERSION - 1;
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .unwrap();
    for migration in cs_storage::MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= older)
    {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", older).unwrap();
    older
}

#[test]
fn t_srv_02_rejects_conflicting_flags_and_until_overflow() {
    for command in [
        &["character", "list", "--world", "1", "--all-worlds"][..],
        &["character", "rename", "1", "Beryl", "--by-id", "--world", "1"][..],
        &["character", "restore", "1", "--by-id", "--world", "1"][..],
        &[
            "character",
            "move",
            "1",
            "--zone",
            "1",
            "--x",
            "1",
            "--y",
            "0",
            "--z",
            "1",
            "--by-id",
            "--world",
            "1",
        ][..],
    ] {
        let out = cmd_with_clean_env().args(command).output().unwrap();
        assert!(!out.status.success(), "{command:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
    }
    for value in [
        "9223372036854775808",
        "9223372036854775808s",
        "9223372036854775807d",
        "9223372036854775807s",
    ] {
        let err = cs_server::admin::account::parse_ban_until(value, 1).unwrap_err();
        assert!(err.to_string().contains("overflows timestamp"), "{err}");
    }
}
