//! Reading the release (SRV-004, OPS-012), `check-content` (SRV-002), the server data checks of
//! event sets, spawns and walk grids (SVD-006, SVD-011, SVD-022) and the profile reload (SRV-032). The release is a folder the real writers made; the server's real loaders read it.

use std::fs;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_bot::proto::{ItemCode, MallRequest, ServerMessage, StallOpen, StallState};
use cs_formats::walk::{Flags, WalkGrid};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, ClientVersions, Limits, PackageBuilder, ReleaseIdentity, ReleaseManifest,
    ReleasePackage, Role, SecretKey, sign_release,
};
use cs_profile::PROFILE_API;
use cs_server::config::ContentConfig;
use cs_server::content::{ContentError, check_content, load_content};
use cs_server::server::Harness;
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

use super::{Content, REALM, Seed, Timed, World, message, zone_barrier};

fn content_config(root: &Path) -> ContentConfig {
    Harness::config(root, REALM).unwrap().content
}

/// A release of one package holding no assets, declaring `profile_api` or nothing.
fn bare_release(profile_api: Option<u32>) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    let limits = Limits::default();
    let store = BlobStore::new(&root, limits);
    let mut builder = PackageBuilder::new(&store, "test.bare".parse().unwrap(), Version::new(1, 0, 0));
    builder.set_profile_api(profile_api);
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
    fs::create_dir_all(root.join("channels")).unwrap();
    fs::write(
        root.join("channels/live.release"),
        release.encode_zstd(&limits).unwrap(),
    )
    .unwrap();
    (dir, root)
}

/// SRV-004: the server reads its assets (role `server` or `both`) through the release's
/// resolver, and refuses a release whose package declares no profile, declares a profile API it
/// does not support, or lacks an asset the server reads. A declared profile with no `profile/`
/// assets is the empty profile.
#[test]
fn srv_004_server_assets_come_through_the_resolver_and_the_profile_api_is_checked() {
    let _timed = Timed::start("srv_004");
    let release = Content::new().build();
    let config = content_config(&release.root);
    let bundle = load_content(&config).unwrap();
    assert_eq!(bundle.release_identity().realm.as_str(), REALM);
    assert!(bundle.profile.manifest().is_some());
    // The zone's server file is a `server` asset, its terrain a `both` asset: each was found
    // through the resolver, and the hosted zones were read from them.
    let server_file: AssetId = "zones/synthetic.cszsrv".parse().unwrap();
    let terrain: AssetId = "terrain/synthetic.csterrain".parse().unwrap();
    let roles = [&server_file, &terrain].map(|id| bundle.resolver.get(id).unwrap().entry().role);
    assert_eq!(roles, [Role::Server, Role::Both]);
    assert!(bundle.hosted_zones.contains_key(&1));
    let report = check_content(&config).unwrap();
    assert!(report.is_ok(), "{:?}", report.problems);
    assert!(report.assets_checked > 0 && report.zones_checked > 0);

    // An asset the server reads is missing from the store: refused, naming it.
    let store = BlobStore::new(&release.root, Limits::default());
    for id in [&terrain, &server_file] {
        let hash = bundle.resolver.get(id).unwrap().entry().hash;
        let path = store.blob_path(hash);
        let kept = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let refused = match load_content(&config) {
            Err(error) => error.to_string(),
            Ok(_) => panic!("loaded a release without {id}"),
        };
        assert!(refused.contains(id.as_str()), "{refused}");
        fs::write(&path, kept).unwrap();
    }
    load_content(&config).unwrap();

    // No profile declaration.
    let (_dir, root) = bare_release(None);
    let refused = load_content(&content_config(&root)).err().unwrap();
    let refused = refused.to_string();
    assert!(refused.contains("package profile_api is missing"), "{refused}");
    // A profile API of another major version.
    let (_dir, root) = bare_release(Some(PROFILE_API.major + 1));
    let refused = load_content(&content_config(&root)).err().unwrap().to_string();
    assert!(refused.contains("profile API"), "{refused}");
    // A declared profile with no `profile/` assets is the empty profile: the release passes the
    // profile check, and is refused only for the tables a server needs.
    let (_dir, root) = bare_release(Some(PROFILE_API.major));
    match load_content(&content_config(&root)) {
        Ok(bundle) => assert!(bundle.profile.manifest().is_none()),
        Err(error) => {
            let text = error.to_string();
            assert!(
                !matches!(error, ContentError::Profile(_))
                    && !text.contains("profile_api")
                    && !text.contains("profile API"),
                "{text}"
            );
        }
    }
}

/// Sign the release of `root` and write the operator's realm file for `realm` beside it.
fn sign(root: &Path, realm: &str, key: &SecretKey) -> PathBuf {
    let frame = fs::read(root.join("channels/live.release")).unwrap();
    fs::write(
        root.join("channels/live.release.sig"),
        sign_release(&frame, &[key]).unwrap(),
    )
    .unwrap();
    let public = key.public_key();
    let file = root.join("operator.csrealm");
    fs::write(
        &file,
        format!(
            "id = \"{realm}\"\nname = \"Synthetic Test\"\n\
             content_url = \"https://content.example.invalid\"\n\
             content_keys = [{{ id = \"{}\", key = \"{}\" }}]\n\
             build_url = \"https://builds.example.invalid\"\nbuild_keys = []\nchannel = \"live\"\n\
             [login]\nhost = \"127.0.0.1\"\nport = 15100\n",
            public.id(),
            STANDARD.encode(public.as_bytes()),
        ),
    )
    .unwrap();
    file
}

/// OPS-012: with `[content] release_dir` and `realm_file`, the server reads
/// `channels/<channel>.release` and its signature from that root under the realm file's ID,
/// channel and keys, and resolves assets from the root's blob store. A failed verification
/// refuses the release.
#[test]
fn ops_012_release_dir_reads_the_signed_release_and_refuses_a_failed_verification() {
    let _timed = Timed::start("ops_012");
    let release = Content::new().build();
    let key = SecretKey::generate().unwrap();
    let realm_file = sign(&release.root, REALM, &key);
    let mut config = content_config(&release.root);
    // `path` is not read in this mode.
    config.path = release.root.join("not-here");
    config.release_dir = Some(release.root.clone());
    config.realm_file = Some(realm_file.clone());

    let bundle = load_content(&config).unwrap();
    let identity = bundle.release_identity();
    assert_eq!(
        (identity.realm.as_str(), identity.channel.as_str()),
        (REALM, "live")
    );
    assert!(bundle.hosted_zones.contains_key(&1));
    // The input folder stays as published: no acceptance history is written into it.
    assert!(!release.root.join("history.json").exists());
    drop(bundle);

    // The mode needs the realm file.
    let mut without = config.clone();
    without.realm_file = None;
    let refused = load_content(&without).err().unwrap().to_string();
    assert!(
        refused.contains("release_dir requires content.realm_file"),
        "{refused}"
    );

    // A signature that does not verify.
    let signature = release.root.join("channels/live.release.sig");
    let good = fs::read(&signature).unwrap();
    fs::write(&signature, b"{}").unwrap();
    assert!(load_content(&config).is_err());
    // A signature by a key the realm file does not list.
    let frame = fs::read(release.root.join("channels/live.release")).unwrap();
    let stranger = SecretKey::generate().unwrap();
    fs::write(&signature, sign_release(&frame, &[&stranger]).unwrap()).unwrap();
    let refused = load_content(&config).err().unwrap().to_string();
    assert!(refused.contains("verification"), "{refused}");
    // A release changed after it was signed.
    fs::write(&signature, &good).unwrap();
    let mut changed = frame.clone();
    let last = changed.len() - 1;
    changed[last] ^= 0x55;
    fs::write(release.root.join("channels/live.release"), &changed).unwrap();
    assert!(load_content(&config).is_err());
    fs::write(release.root.join("channels/live.release"), &frame).unwrap();
    load_content(&config).unwrap();

    // The realm file's ID must be the configured realm's.
    let text = fs::read_to_string(&realm_file).unwrap();
    fs::write(&realm_file, text.replace(REALM, "different-realm")).unwrap();
    assert!(load_content(&config).is_err());
}

/// SRV-002: `check-content` loads every server-side asset of the release and prints each
/// problem it finds.
#[test]
fn srv_002_check_content_reports_a_valid_release_and_every_problem_of_a_broken_one() {
    let _timed = Timed::start("srv_002_check_content");
    let release = Content::new().build();
    let config = content_config(&release.root);
    let mut out = Vec::new();
    let report = cs_server::admin::run_check_content(&config, &mut out).unwrap();
    assert!(report.is_ok());
    let text = String::from_utf8(out).unwrap();
    assert!(!text.is_empty());
    assert!(
        text.contains(&format!(
            "checked {} server-side asset(s), {} hosted zone(s), 0 problem(s)",
            report.assets_checked, report.zones_checked
        )),
        "{text}"
    );

    // A spawn of a template that no table has.
    let broken = Content::new()
        .zone("[[spawn]]\ntemplate = 77\nposition = [8.0, 0.0, 8.0]\n")
        .build();
    let mut out = Vec::new();
    let outcome = cs_server::admin::run_check_content(&content_config(&broken.root), &mut out);
    let text = match outcome {
        Ok(report) => {
            assert!(!report.is_ok(), "the broken release passed");
            String::from_utf8(out).unwrap()
        }
        Err(error) => format!("{}{error}", String::from_utf8(out).unwrap()),
    };
    assert!(text.contains("77"), "{text}");
}

/// The problems `check-content` finds in `content`, as it prints them.
fn problems(content: &Content) -> Vec<String> {
    let release = content.build();
    let report = check_content(&content_config(&release.root)).unwrap();
    report.problems.iter().map(ToString::to_string).collect()
}

fn assert_reported(problems: &[String], expected: &[&str]) {
    for wanted in expected {
        assert!(
            problems.iter().any(|problem| problem.contains(wanted)),
            "missing {wanted:?} in {problems:#?}"
        );
    }
}

/// WAR-087: `question.detain` names a zone and a rectangle whose corners are in order; an
/// unordered one is a content problem, and an ordered one with a heading is not.
#[test]
fn war_087_question_detain_needs_a_zone_and_an_ordered_rectangle() {
    let _timed = Timed::start("war_087_content");
    let detain = |value: &str| Content::new().part("war", &format!("[question]\ndetain = {value}\n"));
    assert_eq!(
        problems(&detain("{zone = 2, area = [4, 4, 6, 8], heading = 0.5}")),
        Vec::<String>::new()
    );
    for value in [
        "{zone = 2, area = [6, 4, 4, 8]}",
        "{zone = 2, area = [4, 8, 6, 4]}",
    ] {
        assert_reported(
            &problems(&detain(value)),
            &["question.detain requires a zone and an ordered rectangle"],
        );
    }
}

/// SVD-006: event sets are server data: the server loads one of kind `events` and role `server`,
/// and its content check refuses an event set asset of another kind. (The package builder
/// refuses an event set of any other role: `cs-pack-core`'s own test.)
#[test]
fn svd_006_event_sets_load_as_server_events_assets_and_another_kind_is_refused() {
    let _timed = Timed::start("svd_006");
    let valid = Content::new().asset(
        "events/global.csevt",
        AssetKind::Events,
        Role::Server,
        b"format = 1\n[[event]]\nid = 9\n".to_vec(),
    );
    assert_eq!(problems(&valid), Vec::<String>::new());

    let raw = Content::new().asset(
        "events/global.csevt",
        AssetKind::Raw,
        Role::Server,
        b"format = 1".to_vec(),
    );
    assert_reported(
        &problems(&raw),
        &["events/global.csevt: expected kind events, found raw"],
    );
}

/// NQS-022, FXR-098 (Q-1714, Q-1718): the server's content check refuses an `effect` action that names no
/// event the profile binds of its own in `effects.events` (an engine event's name included), naming the
/// file, the event and the name; a bound profile event passes.
#[test]
fn fxr_098_an_effect_action_naming_no_profile_event_is_refused_at_load() {
    let _timed = Timed::start("fxr_098_effect_names");
    let content = |name: &str| {
        Content::new()
            .part("effects", "[events.procession]\nids = [7001]")
            .asset(
                "events/global.csevt",
                AssetKind::Events,
                Role::Server,
                format!("format = 1\n[[event]]\nid = 9\ndo = [{{ op = 'effect', event = '{name}', on = 'self' }}]\n")
                    .into_bytes(),
            )
    };
    assert_eq!(problems(&content("procession")), Vec::<String>::new());
    for name in ["level_up", "procesison"] {
        assert_reported(
            &problems(&content(name)),
            &[&format!(
                "events/global.csevt: event 9: effect event \"{name}\" is not an event the profile binds of its \
                 own in effects.events"
            )],
        );
    }
}

/// ISV-061 (Q-1743): `check-content` reports a listed item's combined `price` of 2^53 or more as
/// an invalid `shop_items` row, naming the table, row and column; at 2^53 − 1 it passes. (A
/// `shop_items.price` of 2^53 is refused by the table's schema when the table is compiled.)
#[test]
fn isv_061_q_1743_check_content_reports_a_listing_price_of_2_53_or_more_by_table_row_and_column() {
    let _timed = Timed::start("isv_061_shop_price");
    const LARGEST: u64 = (1 << 53) - 1;
    let content = |price: u64| {
        Content::new()
            .file(
                "tables/items.toml",
                &format!(
                    "[[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\n\
                     slots = [0]\nweight = 3500\n\
                     [[row]]\nid = 2001\nname = 'item.simple_cloak'\ncategory = 'armour'\nmodel = 2\n\
                     slots = [1]\nweight = 1200\n\
                     [[row]]\nid = 2002\nname = 'item.cloth_mantle'\ncategory = 'armour'\nmodel = 3\n\
                     slots = [2]\nweight = 1500\n\
                     [[row]]\nid = 3001\nname = 'item.synthetic_ingot'\nprice = {price}\n"
                ),
            )
            .file("tables/shops.toml", "[[row]]\nid = 4\n")
            .file(
                "tables/shop_items.toml",
                &format!(
                    "[[row]]\nshop = 4\nitem = 1001\npage = 0\nplace = 0\nprice = {LARGEST}\n\
                     [[row]]\nshop = 4\nitem = 3001\npage = 0\nplace = 1\n"
                ),
            )
    };
    assert_eq!(problems(&content(LARGEST)), Vec::<String>::new());
    let too_large = LARGEST + 1;
    let reported = problems(&content(too_large));
    assert_reported(
        &reported,
        &[&format!(
            "tables/shop_items.cstbl: row (4, 0, 1) column item: item 3001's combined price {too_large} is \
                 above {LARGEST}, the largest price a price rule takes"
        )],
    );
    assert_eq!(reported.len(), 1, "{reported:#?}");
}

/// SVD-011, as the server's content check applies it: every spawn's template exists, a path
/// move has a path, a circle's radius is not negative, its points lie inside the zone's terrain,
/// `confine` holds the spawn point, and an `objective` names a keeper or monument link. Each
/// problem names the file, the spawn and the field. (The `war` reference is checked with the
/// profile's wars in `cs-server-data`'s own test; the server defers it with a warning.)
#[test]
fn svd_011_check_content_reports_every_spawn_problem_by_file_spawn_and_field() {
    let _timed = Timed::start("svd_011");
    let content = Content::new()
        .part(
            "war",
            "[[war]]\nid = 4\nname = 'war.example'\nkind = 'event'\nzones = [1]\nmax_minutes = 5\n",
        )
        .templates("[[row]]\nid = 7\n")
        .combat("[[row]]\nid = 7\n")
        .file(
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,link\n1,4,0,flag,1,16\n2,4,1,keeper,1,17\n",
        )
        .zone(
            "
[[spawn]]
template = 7
position = [7.0, 0.0, 7.0]
move = 'path_once'

[[spawn]]
template = 7
position = [9.0, 0.0, 9.0]
confine = [5.0, 5.0, 6.0, 6.0]

[[spawn]]
template = 9
position = [7.0, 0.0, -40.0]
path = [[7.0, -40.0]]

[[spawn]]
template = 7
area = { circle = [7.0, 7.0, -1.0] }

[[spawn]]
template = 7
area = { rect = [7.0, 7.0, 9.0, 9.0] }
objective = 16

[[spawn]]
template = 7
area = { rect = [7.0, 7.0, 9.0, 9.0] }
confine = [8.0, 8.0, 20.0, 20.0]
objective = 17
war = 4
move = 'path_loop'
path = [[8.0, 8.0], [9.0, 9.0]]
",
        );
    let found = problems(&content);
    assert_reported(
        &found,
        &[
            "zones/synthetic.cszsrv: spawn[0].path",
            "zones/synthetic.cszsrv: spawn[1].confine",
            "zones/synthetic.cszsrv: spawn[2].position",
            "zones/synthetic.cszsrv: spawn[2].path[0]",
            "zones/synthetic.cszsrv: spawn[2].template",
            "zones/synthetic.cszsrv: spawn[3].area.circle",
            "zones/synthetic.cszsrv: spawn[4].objective: no keeper or monument links to 16",
        ],
    );
    // The last spawn is valid in every field.
    assert!(
        found.iter().all(|problem| !problem.contains("spawn[5]")),
        "{found:#?}"
    );
}

/// SVD-022: a server file names its walk grid with `walk_grid`, and NPC walkability then follows
/// the grid (SVD-021: blocked outside it); a zone without one lets NPCs walk anywhere inside its
/// terrain and nowhere outside.
#[test]
fn svd_022_walk_grid_key_decides_npc_walkability_and_without_one_the_terrain_does() {
    let _timed = Timed::start("svd_022");
    let grid = WalkGrid::new(
        [6.0, 6.0],
        1.0,
        2,
        2,
        Flags { z_high_closed: true },
        vec![1, 0, 0, 1],
    )
    .unwrap();
    let with_grid = Content::new().grid(grid).build();
    let bundle = load_content(&content_config(&with_grid.root)).unwrap();
    let data = &bundle.server_data;
    assert_eq!(data.walk_grid(1).unwrap().cells, [1, 0, 0, 1]);
    // With `z_high_closed` a cell holds its high-z edge: z = 7.0 is in row 0.
    assert!(data.is_npc_walkable(1, [6.5, 7.0]));
    assert!(!data.is_npc_walkable(1, [7.5, 7.0]));
    assert!(data.is_npc_walkable(1, [7.5, 7.5]));
    // Inside the terrain but outside the grid: blocked.
    assert!(!data.is_npc_walkable(1, [50.0, 50.0]));

    let without = Content::new().zone("").build();
    let bundle = load_content(&content_config(&without.root)).unwrap();
    let data = &bundle.server_data;
    assert!(data.walk_grid(1).is_none());
    // The synthetic terrain covers x from -32 to 96 and z from 0 to 128; TER-033 keeps one 4 m
    // cell at each edge out of it, so inside is x in [-28, 92] and z in [4, 124].
    for inside in [[7.5, 7.0], [50.0, 50.0], [-27.5, 123.5], [91.5, 4.5]] {
        assert!(data.is_npc_walkable(1, inside), "{inside:?}");
    }
    for outside in [
        [-30.0, 10.0],
        [93.0, 10.0],
        [10.0, 2.0],
        [10.0, 126.0],
        [-40.0, 10.0],
        [120.0, 120.0],
    ] {
        assert!(!data.is_npc_walkable(1, outside), "{outside:?}");
    }
}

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

fn market(enabled: bool, maximum: u64, places: u32) -> Content {
    // Zones 1 and 2 are one map with one server file.
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\n\
             values = ['looks', 'stalls', 'stalls_world']\n",
        )
        .file(
            "profile/stalls.toml",
            &format!("[stall]\nenabled = {enabled}\nplaces = {places}\n[mall]\nenabled = {enabled}\n"),
        )
        .file(
            "profile/world/stalls.toml",
            &format!("[mall]\nbalance_max = {maximum}\n"),
        )
}

/// SRV-032: a reload re-reads the running release's profile and validates it as at start-up.
/// The keys that apply at a reload take effect (`stall.enabled`, `mall.enabled`: open stalls
/// and mall sessions end), every other changed key is listed as needing a restart and keeps its
/// running value, and a reload that fails validation changes nothing.
#[tokio::test]
async fn srv_032_reload_applies_the_reloadable_keys_lists_the_rest_and_refuses_an_invalid_profile() {
    let _timed = Timed::start("srv_032");
    let world = World::start(market(true, 100, 4)).await;
    let root = world._release.root.clone();
    let seller = world.player(Seed::new("Seller")).await;
    let buyer = world.player(Seed::new("Buyer").at(8.0, 4.0)).await;
    let (mut seller_bot, seller_entity, _) = world.join("Seller", seller).await;
    let (mut buyer_bot, buyer_entity, _) = world.join("Buyer", buyer).await;
    let result = |seq: u16, code: ItemCode| {
        move |message: ServerMessage| match message {
            ServerMessage::ItemResult(result) if result.seq == seq => {
                assert_eq!(result.code, code, "{result:?}");
                Some(())
            }
            _ => None,
        }
    };
    seller_bot.stall_open(StallOpen { seq: 1 }).unwrap();
    message(&mut seller_bot, result(1, ItemCode::Ok)).await;
    buyer_bot.mall_request(MallRequest { seq: 1 }).unwrap();
    message(&mut buyer_bot, |message| {
        matches!(message, ServerMessage::MallOpen(_)).then_some(())
    })
    .await;

    // Nothing changed in the folder: the reload succeeds and applies nothing new.
    let report = world.server().reload_profile().await.unwrap();
    assert_eq!(
        report.to_string(),
        "Applied: stall.enabled, mall.enabled\nRestart required: none\n"
    );

    // A release that fails the start-up validation (a spawn of a template no table has):
    // refused with the error, and the stall and the mall stay open.
    let invalid = market(false, 500, 4)
        .zone("[[spawn]]\ntemplate = 77\nposition = [8.0, 0.0, 8.0]\n")
        .build();
    for directory in ["channels", "blobs"] {
        copy_tree(&invalid.root.join(directory), &root.join(directory));
    }
    let refused = world.server().reload_profile().await.err().unwrap().to_string();
    assert!(refused.contains("77"), "{refused}");
    let before = zone_barrier(&mut seller_bot, seller_entity).await;
    assert!(
        !before
            .iter()
            .any(|message| matches!(message, ServerMessage::StallPlaces(_))),
        "{before:?}"
    );
    let before = zone_barrier(&mut buyer_bot, buyer_entity).await;
    assert!(
        !before
            .iter()
            .any(|message| matches!(message, ServerMessage::MallClosed(_))),
        "{before:?}"
    );
    seller_bot.stall_open(StallOpen { seq: 2 }).unwrap();
    message(&mut seller_bot, result(2, ItemCode::WrongState)).await;

    // A valid profile with both switches off and another balance ceiling.
    let disabled = market(false, 500, 4).build();
    for directory in ["channels", "blobs"] {
        copy_tree(&disabled.root.join(directory), &root.join(directory));
    }
    let report = world.server().reload_profile().await.unwrap();
    assert_eq!(
        report.to_string(),
        "Applied: stall.enabled, mall.enabled\nRestart required: mall.balance_max\n"
    );
    message(&mut seller_bot, |message| {
        matches!(message, ServerMessage::StallPlaces(places) if places.state == StallState::None)
            .then_some(())
    })
    .await;
    message(&mut buyer_bot, |message| match message {
        ServerMessage::MallClosed(closed) => {
            assert_eq!(closed.code, ItemCode::Unavailable);
            Some(())
        }
        _ => None,
    })
    .await;
    // The switches are off now.
    seller_bot.stall_open(StallOpen { seq: 3 }).unwrap();
    message(&mut seller_bot, result(3, ItemCode::Unavailable)).await;
    buyer_bot.mall_request(MallRequest { seq: 2 }).unwrap();
    message(&mut buyer_bot, result(2, ItemCode::Unavailable)).await;
    // The key that needs a restart kept its running value.
    assert_eq!(
        world.server().content().profile.int("mall.balance_max"),
        Some(100)
    );
    world.end().await;
}
