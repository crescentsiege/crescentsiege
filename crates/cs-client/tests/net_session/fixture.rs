use std::{collections::BTreeMap, fs, num::NonZeroU64, path::Path};

use cs_formats::{
    admitted,
    table::NoResolver,
    table::source::{SourceFormat, SourceOptions, compile_format},
    terrain,
    zone::{CellType, Grid, GridLists, Header, Zone},
};
use cs_pack_core::{
    AssetKind, BlobStore, Channel, ClientVersions, FolderRules, Limits, PackageAsset, PackageBuilder,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role,
};
use cs_profile::{
    MemorySource, PROFILE_API, Profile,
    engine::{engine_tables, profile_schema},
};
use cs_server::{config::ServerConfig, server::Server};
use cs_storage::{CharacterState, GmLevel, NewCharacter, PasswordHashConfig, password};
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::time::timeout;

pub const REALM: &str = "synthetic-test";
pub const WORLD: u16 = 1;
pub const FIRST_ZONE: u16 = 1;
pub const PASSWORD: &str = "SyntheticTest9!";
/// The longest a live stage may take in real time. It only bounds a hang: a stage normally ends in
/// well under a second, but builds and coverage runs on the same machine can slow it many times over.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn server() -> (TempDir, Server) {
    server_with_files(|_| {}).await
}

pub async fn server_with_files(edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) -> (TempDir, Server) {
    let (temp, config) = server_config();
    release(&temp.path().join("content"), edit);
    let server = Server::start(config).await.unwrap();
    (temp, server)
}

pub fn server_config() -> (TempDir, ServerConfig) {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("server.toml");
    fs::write(
        &config,
        format!(
            r#"
[login]
address = "127.0.0.1"
port = 0
open_registration = true
argon2_memory_kib = 19456
argon2_iterations = 1

[world]
id = {WORLD}
name = "Synthetic World"
address = "127.0.0.2"
port = 0

[server]
shutdown_countdown = "0s"
status_socket = ""

[tls]
dev_plaintext = true

[content]
path = "content"
realm = "{REALM}"

[storage]
path = "server.sqlite"
"#
        ),
    )
    .unwrap();
    let config = ServerConfig::load_with_env(Some(&config), &BTreeMap::new(), &[]).unwrap();
    (temp, config)
}

pub async fn seed(server: &Server, account: &str, name: &str, position: [f32; 3], hp: u32) -> u64 {
    seed_with_gm(server, account, name, position, [hp, 0], GmLevel::Player).await
}

pub async fn seed_with_gm(
    server: &Server,
    account: &str,
    name: &str,
    position: [f32; 3],
    [hp, mp]: [u32; 2],
    gm: GmLevel,
) -> u64 {
    seed_character(
        server,
        account,
        gm,
        NewCharacter {
            account_id: cs_storage::AccountId(0),
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            state: CharacterState {
                zone: FIRST_ZONE,
                position,
                hp,
                mp,
                ..Default::default()
            },
        },
    )
    .await
}

pub async fn seed_character(server: &Server, account: &str, gm: GmLevel, mut character: NewCharacter) -> u64 {
    let hash = password::hash(
        PASSWORD,
        &PasswordHashConfig {
            memory_kib: 19_456,
            iterations: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let storage = server.storage();
    let account = timeout(WAIT, storage.create_account(account, hash).unwrap())
        .await
        .unwrap()
        .unwrap();
    if gm != GmLevel::Player {
        timeout(WAIT, storage.set_gm_level(account.id, gm).unwrap())
            .await
            .unwrap()
            .unwrap();
    }
    character.account_id = account.id;
    let character = storage.create_character(character).unwrap();
    timeout(WAIT, character).await.unwrap().unwrap().id.0
}

// Package the same synthetic zone and profile inputs as the server's own
// network tests. Only assets required by the headless server are included.
fn release(root: &Path, edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) {
    release_with_roles(root, edit, &BTreeMap::new());
}

pub fn release_with_roles(
    root: &Path,
    edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>),
    roles: &BTreeMap<&str, Role>,
) {
    let limits = Limits::default();
    let store = BlobStore::new(root, limits);
    let mut files = cs_testdata::build_files().unwrap();
    let manifest = files.get_mut("profile/profile.toml").unwrap();
    *manifest = std::str::from_utf8(manifest)
        .unwrap()
        .replace("values = [\"looks\"]", "values = [\"looks\", \"logout\"]")
        .into_bytes();
    files.insert("profile/logout.toml".into(), b"combat_delay = 5\n".to_vec());
    files.retain(|path, _| {
        path.starts_with("profile/") || path.starts_with("tables/") || path.ends_with(".cszsrv")
    });
    edit(&mut files);

    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [Vec::<u32>::new()]).unwrap();
    let zone = Zone {
        header: Header {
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
    // An `edit` may supply its own zone or terrain under these IDs; the defaults fill only what it left out.
    files
        .entry("zones/synthetic.cszone".into())
        .or_insert_with(|| zone.to_bytes().unwrap());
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
    files
        .entry("terrain/synthetic.csterrain".into())
        .or_insert_with(|| terrain::write(&floor).unwrap());

    let mut source = MemorySource::new();
    for (id, bytes) in &files {
        // This profile load only supplies table schemas. The server loads the packaged rules.
        if (id.starts_with("profile/") && !id.ends_with(".luau")) || id.starts_with("strings/") {
            source.insert(id, bytes.clone());
        }
    }
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    let mut builder = PackageBuilder::new(
        &store,
        cs_testdata::PACKAGE_NAME.parse().unwrap(),
        cs_testdata::PACKAGE_VERSION.parse().unwrap(),
    );
    builder.set_profile_api(Some(PROFILE_API.major));
    let rules = FolderRules::default();
    let mut assets = Vec::new();
    for (path, raw) in files {
        let id = path.parse().unwrap();
        let kind = rules.kind_for(&id).unwrap();
        let role = match path.as_str() {
            "tables/item_looks.toml" | "tables/looks.toml" | "tables/effects.toml" | "tables/sound.toml" => {
                Role::Client
            }
            "tables/npc_combat.toml" | "tables/service_recipes.toml" | "tables/fortune_weights.toml" => {
                Role::Server
            }
            // PKG-034 (Q-1532): every profile/world/ file is server data.
            path if path.starts_with("profile/world/") => Role::Server,
            _ => rules.role_for(&id),
        };
        let (id, bytes) = if kind == AssetKind::Table {
            let name = path
                .strip_prefix("tables/")
                .unwrap()
                .strip_suffix(".toml")
                .unwrap();
            let schema = profile.tables().schema(name).unwrap();
            let compiled = compile_format(
                schema,
                &path,
                &raw,
                SourceFormat::Toml,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap();
            (
                cs_profile::compiled_table_id(name).parse().unwrap(),
                compiled.bytes,
            )
        } else {
            (id, raw)
        };
        assets.push((id, kind, role, bytes));
    }
    for (id, kind, role, bytes) in &assets {
        let role = roles.get(id.as_str()).unwrap_or(role);
        builder
            .add_asset(PackageAsset {
                id: id.clone(),
                kind: *kind,
                role: *role,
                format: admitted::current(kind.as_str()).unwrap(),
                bytes,
                already_compressed: false,
            })
            .unwrap();
    }
    let (manifest, manifest_hash) = builder.build().unwrap();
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
    fs::create_dir_all(&channels).unwrap();
    fs::write(
        channels.join("live.release"),
        release.encode_zstd(&limits).unwrap(),
    )
    .unwrap();
}

pub const RESPAWN_START: [f32; 3] = [12.0, 0.0, 12.0];
// Both sides of the live HUD fight use this bonus for the unarmed player's reach.
pub const M6_FIGHT_COMBAT: &str = "reach_slack = 2.0\n";
pub const M6_NPC_TEMPLATES: &str = r#"
[[row]]
id = 1
kind = "monster"
nation = 2
name = "npc.field_guard"
[[row]]
id = 2
kind = "monster"
nation = 2
level = 80
name = "npc.field_caster"
"#;

// The private server exit fixture (cs-server/tests/zone/m6_exit.rs) supplies the zone,
// two monster roles and start-point protection. Fix damage and add mapped actions and
// a level threshold so the same exchange produces exact HUD expectations.
pub fn add_exit_fight(files: &mut BTreeMap<String, Vec<u8>>) {
    files.insert(
        cs_profile::MANIFEST_ID.into(),
        b"name = 'synthetic'
version = '1.0.0'
profile_api = '1.0'
[parts]
values = ['looks', 'logout', 'respawn', 'npc', 'level', 'combat']"
            .to_vec(),
    );
    for (path, data) in [
        ("profile/combat.toml", M6_FIGHT_COMBAT),
        (
            "profile/respawn.toml",
            "sources = ['start']
protect_time = 2.0",
        ),
        (
            "profile/npc.toml",
            "corpse_time = 1.5
cast_action = 42",
        ),
        (
            "profile/level.toml",
            "experience_mode = 'per_level'
refill = false",
        ),
        (
            "tables/levels.toml",
            "[[row]]
level = 1
experience = 100
[[row]]
level = 2
experience = 200",
        ),
        ("tables/npc_templates.toml", M6_NPC_TEMPLATES),
        (
            "zones/synthetic.cszsrv",
            r#"
format = 1
start = { position = [12.0, 0.0, 12.0], heading = 0.75 }
[[spawn]]
template = 1
position = [20.0, 0.0, 12.0]
move = "stand"
respawn_mode = "never"
"#,
        ),
        (
            "tables/npc_combat.toml",
            r#"
[[row]]
id = 1
hp_max = 300
experience = 150
aggression = "passive"
idle_time = 0.1
attack_interval = 0.5
[[row]]
id = 2
hp_max = 1000
aggression = "aggressive"
search_range = 6.0
idle_time = 0.1
attack_interval = 0.5
attack_style = "ranged"
attack_range = 6.0
cast_time = 0.25
"#,
        ),
        (
            "profile/rules/exit.luau",
            r#"
return {
    derive_stats = function()
        return { hp_max = 100, mp_max = 50, attack_interval = 2.5, attack_reach = 0, values = {} }
    end,
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        local hp = if attacker.kind == "player" then 150 elseif attacker.template.id == 2 then 1000 else 1
        local mp = if attacker.kind ~= "player" and attacker.template.id == 1 then 2 else 0
        return {hp = hp, mp = mp, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    npc_action = function()
        return {kind = "special", action = 41, area = false, extra_delay = 3}
    end,
    regen = function() return {hp = 0, mp = 0} end,
    death_penalty = function() return 10 end,
    respawn_vitals = function() return {hp = 47, mp = 23} end
}
"#,
        ),
    ] {
        files.insert(path.into(), data.as_bytes().to_vec());
    }
}
