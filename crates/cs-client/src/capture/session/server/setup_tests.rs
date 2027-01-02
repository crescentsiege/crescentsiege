use cs_formats::zone_server::SpawnHeading;
use cs_storage::{
    StorageOwner, clans,
    world::{WorldRequest, WorldResponse},
};

use super::{rank_mark_tests::fixture, setup::WindowKind, *};

/// The first-login quest of the synthetic release (`auto_offer = start`).
const INTRO: u32 = 91;

/// A synthetic release with the tables a REF-020A setup's new fields read: levels, clan tiers and cloaks, the
/// inventory areas with storage, and a quest a first login starts; `hud` adds a `profile/hud.toml`, and `mode` is
/// WLD-094's `level.experience_mode`. `extra` adds or replaces files; a `profile/<part>.toml` among them turns on
/// that part, and a `profile/world/<part>.toml` the `<part>_world` part. `assets` adds binary package assets; one under the fixture's zone or terrain ID replaces that asset.
pub(super) fn release(
    root: &Path,
    hud: Option<&str>,
    mode: &str,
    extra: &[(&str, &str)],
    assets: &[(&str, &[u8])],
) -> std::path::PathBuf {
    release_roles(root, (hud, mode), extra, assets, &BTreeMap::new())
}

/// As [`release`], with package roles by compiled asset ID that replace the builder's (a client table such as
/// `tables/portraits.cstbl`).
fn release_roles(
    root: &Path,
    (hud, mode): (Option<&str>, &str),
    extra: &[(&str, &str)],
    assets: &[(&str, &[u8])],
    roles: &BTreeMap<&str, cs_pack_core::Role>,
) -> std::path::PathBuf {
    fixture::release_with_roles(
        root,
        |files| {
            let mut parts = "\"logout\", \"social\", \"level\"".to_owned();
            for part in hud.map(|_| "hud").into_iter().chain(
                extra
                    .iter()
                    .filter(|(path, _)| !path.starts_with("profile/tables/"))
                    .filter_map(|(path, _)| path.strip_prefix("profile/")?.strip_suffix(".toml")),
            ) {
                // A `profile/world/<part>.toml` is the `<part>_world` part's file; `quests_party`'s world file is
                // its own group's.
                let part = match part {
                    "world/quests_party" => "quests_party".to_owned(),
                    part => part
                        .strip_prefix("world/")
                        .map_or_else(|| part.to_owned(), |part| format!("{part}_world")),
                };
                parts.push_str(&format!(", \"{part}\""));
            }
            let parts = parts.as_str();
            // A `profile/tables/<name>.schema.toml` is an extension table the profile lists (TBL-010).
            let tables: Vec<_> = extra
                .iter()
                .filter_map(|(path, _)| path.strip_prefix("profile/tables/")?.strip_suffix(".schema.toml"))
                .map(|name| format!("\"{name}\""))
                .collect();
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            let mut text = std::str::from_utf8(manifest)
                .unwrap()
                .replace("\"logout\"", parts);
            if !tables.is_empty() {
                text.push_str(&format!("\ntables = [{}]\n", tables.join(", ")));
            }
            *manifest = text.into_bytes();
            if let Some(hud) = hud {
                files.insert("profile/hud.toml".into(), hud.as_bytes().to_vec());
            }
            for (path, text) in [
                (
                    "profile/social.toml",
                    "[clans]\ngrade_max = 4\ngrades = [{ points = 1000, grade = 2 }, { points = 100, grade = 3 }]\n",
                ),
                ("profile/level.toml", &format!("experience_mode = '{mode}'\n")),
                (
                    "tables/levels.toml",
                    "[[row]]\nlevel = 1\nexperience = 100\n[[row]]\nlevel = 2\nexperience = 400\n",
                ),
                (
                    "tables/clan_tiers.toml",
                    "[[row]]\nid = 1\n[[row]]\nid = 2\n[[row]]\nid = 5\ndisplay_grade = 1\n",
                ),
                ("tables/clan_cloaks.toml", "[[row]]\nid = 7\nplug_model = 1\n"),
                (
                    "tables/inventory_areas.toml",
                    "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\nsize = 1\n\
                     [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n\
                     [[row]]\nid = 2\nkey = 'storage'\nkind = 'storage'\nsize = 8\n",
                ),
                (
                    "tables/quests.toml",
                    "[[row]]\nid = 91\ntitle = 'test.quest'\nauto_offer = 'start'\n",
                ),
                (
                    "tables/quest_steps.toml",
                    "[[row]]\nquest = 91\nstep = 1\nvariant = 0\n",
                ),
            ] {
                files.insert(path.into(), text.as_bytes().to_vec());
            }
            for (path, text) in extra {
                // A loose string source is packed as its compiled namespace (STR-003, STR-005).
                if let Some((language, namespace)) = path
                    .strip_prefix("strings/")
                    .and_then(|rest| rest.strip_suffix(".toml"))
                    .and_then(|rest| rest.split_once('/'))
                {
                    let table = strings::parse_source(language, namespace, text.as_bytes()).unwrap();
                    files.insert(
                        strings::asset_path(language, namespace).unwrap(),
                        strings::write(&table).unwrap(),
                    );
                    continue;
                }
                files.insert((*path).into(), text.as_bytes().to_vec());
            }
            for (path, bytes) in assets {
                files.insert((*path).into(), bytes.to_vec());
            }
        },
        roles,
    );
    root.join("channels/live.release")
}

/// Reads a REF-020A setup folder holding `start` and starts its replay server.
fn replay(root: &Path, start: &str) -> Result<Embedded> {
    replay_with(root, start, None, "per_level")
}

fn replay_with(root: &Path, start: &str, hud: Option<&str>, mode: &str) -> Result<Embedded> {
    replay_files(root, start, (hud, mode), &[])
}

fn replay_files(
    root: &Path,
    start: &str,
    (hud, mode): (Option<&str>, &str),
    extra: &[(&str, &str)],
) -> Result<Embedded> {
    let release = release(&root.join("content"), hud, mode, extra, &[]);
    replay_release(root, start, &release)
}

/// Writes a REF-020A setup folder under `root` holding `start` and starts its replay server on `release`.
pub(super) fn replay_release(root: &Path, start: &str, release: &Path) -> Result<Embedded> {
    replay_release_steps(
        root,
        start,
        release,
        "[[step]]\nt = 0\naction = 'mark'\nname = 'image'\n",
    )
}

/// As [`replay_release`], with `steps` as the setup's `steps.toml` (ending with its `image` mark).
fn replay_release_steps(root: &Path, start: &str, release: &Path, steps: &str) -> Result<Embedded> {
    replay_release_capture(root, start, release, steps, "")
}

/// As [`replay_release_steps`], with `setup` (such as `setup = 'shared'`) among the capture's keys.
fn replay_release_capture(
    root: &Path,
    start: &str,
    release: &Path,
    steps: &str,
    setup: &str,
) -> Result<Embedded> {
    let folder = root.join("hud/setup");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("start.toml"), start).unwrap();
    fs::write(folder.join("steps.toml"), steps).unwrap();
    let capture: cs_engine::capture::model::Capture = toml::from_str(&format!(
        "kind = 'screenshot'\nviewport = {{ width = 1024, height = 768 }}\n{setup}"
    ))
    .unwrap();
    let recording =
        Recording::read_sidecars(&folder, capture, "setup".into(), Some("image.png".into()), vec![])?;
    let source = Content::open(release)?;
    Embedded::start(&recording, &source, release, root)
}

const CHARACTER: &str = "[session.start.character]
race = 1
class = 1
level = 2
zone = 1
position = [5, 0, 5]
heading = 0
";

fn session_start(character: &str, clan: &str) -> String {
    format!(
        "[session.start]
storage_gold = 4321
storage = [[3, 1001, 1], {{ slot = 5, item = 2001, count = 1 }}]
{CHARACTER}{character}
[session.start.clan]
role = 'chief'
{clan}
[[session.start.placements]]
id = 'member'
kind = 'player'
name = 'Offline Member'
ground = [6, 6]
clan_member = true
online = false
"
    )
}

#[test]
fn q1726_session_start_setup_seeds_every_new_field() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start(
        "gm = true\nexperience_percent = 25.0\nnational_points = 1234\nfirst_session = false\n",
        "type = 2\npoints = 1500\ncloak = 7\n",
    );
    let local = replay(temp.path(), &start).unwrap();
    let storage = local.server.storage();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(storage.load_character(id).unwrap())
        .unwrap()
        .unwrap();
    // `experience_percent`: the server's experience for a quarter of level 2's need (400, per level).
    let content = local.content();
    assert_eq!(content.experience_at_percent(2, 25.0), Some(100));
    assert_eq!(character.state.experience, 100);
    // `national_points`: WAR-042's total.
    assert_eq!(character.state.standing.points, 1234);
    // `first_session = false`: the quest a first login starts is already done.
    assert_eq!(
        character
            .state
            .events
            .quests
            .get(&INTRO)
            .map(|record| record.status),
        Some(cs_storage::QuestStatus::Done)
    );
    // `gm`: the account holds the profile's lowest GM level, which the scoped GM commands restore.
    let account = character.account_id.unwrap();
    let gm = local
        .runtime
        .block_on(storage.get_account_by_id(account).unwrap())
        .unwrap()
        .unwrap()
        .gm_level;
    assert_eq!((gm, local.gm), (GmLevel::GameMaster, GmLevel::GameMaster));
    // `storage` and `storage_gold`: the inn storage the server's `item_storage` names (the account's).
    let target = content.item_storage(local.world, Some(account), id).unwrap();
    assert_eq!(
        (target.owner, target.area, target.size),
        (StorageOwner::Account(local.world, account), 2, 8)
    );
    let held = local
        .runtime
        .block_on(storage.load_item_storage(target.owner, target.area).unwrap())
        .unwrap();
    assert_eq!(held.money, 4321);
    assert_eq!(
        held.slots
            .iter()
            .map(|slot| (slot.place.index, slot.item.item, slot.item.count))
            .collect::<Vec<_>>(),
        [(3, 1001, 1), (5, 2001, 1)]
    );
    // `[clan]` `type`, `points` and `cloak`; the grade the server's `seed_grade` gives (`clans.grades` for 1,500
    // points), for the chief and the offline member.
    let reply = local
        .runtime
        .block_on(
            storage
                .world_request(WorldRequest::Clan(Box::new(clans::Request::Load(local.world))))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Clan(clans::Response::Snapshot { clans, members, .. }) = reply else {
        panic!("{reply:?}")
    };
    let [clan] = clans.as_slice() else {
        panic!("{clans:?}")
    };
    assert_eq!(
        (clan.tier, clan.grade, clan.points, clan.cloak, clan.chief),
        (2, 2, 1500, 7, id)
    );
    assert_eq!(cs_server::clans::seed_grade(content, clan, 2).unwrap(), Some(2));
    // An offline `clan_member` placement joins the clan without entering the world.
    assert!(
        members
            .iter()
            .any(|member| member.name == "Offline Member" && member.clan == clan.id),
        "{members:?}"
    );
    assert!(local.players.is_empty());
    local.shutdown().unwrap();
}

#[test]
fn q1726_first_session_keeps_the_first_login_quest() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start("first_session = true\n", "grade = 3\n");
    let local = replay(temp.path(), &start).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    // Q-1728: the server starts the first-login quest itself, and the national points stay at a new character's 0, so
    // the client's first-session tips and National Point box come as on a first login.
    assert!(!character.state.events.quests.contains_key(&INTRO));
    assert_eq!(character.state.standing.points, 0);
    assert_eq!(local.gm, GmLevel::Player);
    local.shutdown().unwrap();
}

fn stored_clans(local: &Embedded) -> Vec<clans::Clan> {
    let reply = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .world_request(WorldRequest::Clan(Box::new(clans::Request::Load(local.world))))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Clan(clans::Response::Snapshot { clans, .. }) = reply else {
        panic!("{reply:?}")
    };
    clans
}

/// Q-1728: a left-out grade is the server's `seed_grade` for the tier and points; with neither `type` nor `grade` the
/// clan is created as a new clan would be (the profile's creation tier); a tier without a `clan_tiers` row is refused.
#[test]
fn q1726_clan_grade_is_optional_and_comes_from_the_profile() {
    let temp = tempfile::tempdir().unwrap();
    for (clan, tier, grade) in [
        ("type = 5\n", 5, 4),
        ("type = 5\npoints = 150\n", 5, 3),
        ("points = 1000\n", 1, 2),
        ("", 1, 4),
    ] {
        let root = temp.path().join(tier.to_string()).join(grade.to_string());
        let local = replay(&root, &session_start("", clan)).unwrap();
        let [stored] = stored_clans(&local).try_into().unwrap();
        assert_eq!(
            (stored.tier, stored.grade, stored.cloak),
            (tier, grade, 0),
            "{clan}"
        );
        assert_eq!(
            cs_server::clans::seed_grade(local.content(), &stored, 2).unwrap(),
            Some(grade),
            "{clan}"
        );
        local.shutdown().unwrap();
    }
    let error = replay(&temp.path().join("unknown"), &session_start("", "type = 9\n"))
        .err()
        .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(error.to_string(), "clan.type 9 has no clan_tiers row");
}

/// Q-1728: `cloak` is a `clan_cloaks` row ID; an ID with no row is refused.
#[test]
fn q1728_unknown_cloak_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let error = replay(temp.path(), &session_start("", "grade = 3\ncloak = 8\n"))
        .err()
        .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(error.to_string(), "clan.cloak 8 has no clan_cloaks row");
}

/// REF-020A (Q-1726) with WAR-105 and WKC-108: the start's `[clan]` `type` is the clan's tier, which the server's
/// `CloakList` reads, so the chief of a `type = 2` clan with `grade = 3` is offered no `tint_points` while
/// `cloaks.tint_min_tier` is 3 (the client then refuses a chosen colour), and the chief of a tier-5 clan is.
#[test]
fn q1726_clan_type_is_the_tier_the_cloak_tint_follows() {
    let temp = tempfile::tempdir().unwrap();
    let files = [
        (
            "profile/war.toml",
            "[cloaks]\ntint_min_tier = 3\ntint_points = 36000\n",
        ),
        (
            "zones/synthetic.cszsrv",
            "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
             [[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 6.0]\nmove = 'stand'\nrespawn_mode = 'never'\n",
        ),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid = 1\nkind = 'npc'\nname = 'npc.keeper'\n",
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid = 1\nhp_max = 100\naggression = 'peaceful'\nfeature = 'cloaks'\n",
        ),
        (
            "tables/clan_cloak_prices.toml",
            "[[row]]\ncloak = 7\nprice = 100\nclan_points = 0\nmin_tier = 1\nmax_grade = 0\nowner_only = false\n",
        ),
    ];
    for (clan, tint) in [
        ("type = 2\ngrade = 3\n", None),
        ("type = 5\ngrade = 3\n", Some(36000)),
    ] {
        let root = temp.path().join(clan.lines().next().unwrap().replace(" = ", "-"));
        let release = release_roles(
            &root.join("content"),
            (None, "per_level"),
            &files,
            &[],
            &BTreeMap::from([("tables/clan_cloak_prices.cstbl", cs_pack_core::Role::Server)]),
        );
        let local = replay_release(&root, &session_start("", clan), &release).unwrap();
        let (character, _) = local.replay.unwrap();
        let npc = local.spawn(&keeper_placement(), [5.0, 0.0, 5.0], 0.0).unwrap().id;
        let list = local.runtime.block_on(async {
            let endpoint = &local.endpoint;
            let pin = STANDARD.encode(endpoint.pin.unwrap());
            let tls = cs_bot::BotTls::pinned(&[&pin]).unwrap();
            let realm = endpoint.realm.as_deref().unwrap();
            let hello = |role| cs_bot::Bot::hello_request("capture", cs_proto::Platform::Other, realm, role);
            let mut login =
                cs_bot::Bot::connect(local.server.login_addr().unwrap(), "127.0.0.1", tls.clone())
                    .await
                    .unwrap();
            login.hello(hello(cs_proto::Role::Login)).await.unwrap().unwrap();
            login
                .login(&local.account_name, endpoint.password.as_deref().unwrap())
                .await
                .unwrap()
                .unwrap();
            let ticket = login.select_server(local.world).await.unwrap();
            let world_addr = local.server.world_addr(local.world).unwrap();
            let mut bot = cs_bot::Bot::connect(world_addr, "127.0.0.1", tls).await.unwrap();
            bot.hello(hello(cs_proto::Role::World)).await.unwrap().unwrap();
            bot.ticket(&ticket.ticket).await.unwrap();
            let enter = bot.select_character(character.0).await.unwrap();
            bot.zone_ready(enter.zone).await.unwrap();
            bot.interact(npc).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                match tokio::time::timeout_at(deadline, bot.recv()).await {
                    Ok(Ok(ServerMessage::CloakList(list))) => break Some(list),
                    Ok(Ok(_)) => {}
                    _ => break None,
                }
            }
        });
        local.shutdown().unwrap();
        let list = list.unwrap_or_else(|| panic!("{clan}: no CloakList from the cloak NPC"));
        assert_eq!(
            list.cloaks.iter().map(|offer| offer.cloak).collect::<Vec<_>>(),
            [7],
            "{clan}"
        );
        assert_eq!(list.tint_points, tint, "{clan}");
    }
}

/// Q-1726: `seed_item_storage` keeps a slot's index only, so the reader refuses an index outside the storage.
#[test]
fn q1728_storage_index_outside_the_storage_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start("", "grade = 3\n").replace("[3, 1001, 1]", "[8, 1001, 1]");
    let error = replay(temp.path(), &start).err().unwrap();
    assert_eq!(
        error.to_string(),
        "storage slot 8 is outside the storage (size 8)"
    );
}

/// Q-1728: a placement's `gm = true` is the character's GM level, the higher of `hud.gm_level` and
/// `controls.gm_level`.
#[test]
fn q1728_placement_gm_takes_the_profile_level() {
    let temp = tempfile::tempdir().unwrap();
    let start =
        session_start("gm = true\n", "grade = 3\n").replace("online = false", "online = false\ngm = true");
    let local = replay_with(temp.path(), &start, Some("gm_level = 3\n"), "per_level").unwrap();
    assert_eq!(local.gm, GmLevel::Administrator);
    let placed = local
        .runtime
        .block_on(local.server.storage().get_account_by_name("ReplayBot0").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(placed.gm_level, GmLevel::Administrator);
    local.shutdown().unwrap();
}

/// Q-1728: an `experience` event's `percent` is the server's experience for that fill of the character's level,
/// reached from the experience the client last received; an `amount` is the change itself.
#[test]
fn q1728_experience_event_percent_uses_the_server_experience() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &session_start("", "grade = 3\n")).unwrap();
    let target = local.content().experience_at_percent(2, 62.5).unwrap();
    assert_eq!(target, 250);
    assert_eq!(local.experience_change(None, Some(62.5), (2, 100)).unwrap(), 150);
    assert_eq!(local.experience_change(None, Some(0.0), (2, 100)).unwrap(), -100);
    assert_eq!(local.experience_change(Some(-7), None, (2, 100)).unwrap(), -7);
    let error = local.experience_change(None, Some(50.0), (3, 0)).err().unwrap();
    assert!(error.is::<PrerequisiteMissing>(), "{error}");
    local.shutdown().unwrap();
}

/// Q-1730: `premium` is recorded state: a start with one loads and replays unseeded, with a note.
#[test]
fn q1730_premium_is_noted_not_seeded() {
    let temp = tempfile::tempdir().unwrap();
    let start =
        session_start("", "grade = 3\n").replace("[session.start]\n", "[session.start]\npremium = 5\n");
    let local = replay(temp.path(), &start).unwrap();
    assert!(
        local
            .notes
            .contains(&"premium 5 is recorded state and is not seeded (Q-1730)".to_owned()),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
    let local = replay(&temp.path().join("plain"), &session_start("", "grade = 3\n")).unwrap();
    assert!(
        !local.notes.iter().any(|note| note.contains("premium")),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
}

/// Q-1730: in `cumulative` mode a bar fill never seeds experience below the level's start (the `levels` row of the
/// level below); in `per_level` mode a level starts at 0.
#[test]
fn q1730_cumulative_experience_percent_is_never_below_the_level_start() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start("experience_percent = 10.0\n", "grade = 3\n");
    let local = replay_with(temp.path(), &start, None, "cumulative").unwrap();
    let content = local.content();
    let seeded = bar_experience(content, 2, 10.0).unwrap();
    assert_eq!(Some(seeded), content.experience_at_percent(2, 10.0));
    // Level 2 starts at the level-1 row's 100.
    assert!(seeded >= 100, "{seeded}");
    assert_eq!(bar_experience(content, 2, 0.0).unwrap(), 100);
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(character.state.experience, seeded);
    assert_eq!(local.experience_change(None, Some(0.0), (2, 150)).unwrap(), -50);
    local.shutdown().unwrap();
    let local = replay(&temp.path().join("per-level"), &start).unwrap();
    assert_eq!(bar_experience(local.content(), 2, 0.0).unwrap(), 0);
    local.shutdown().unwrap();
}

/// Zone 1's server file with the synthetic start point and one spawn of template 1, and the templates: 1 (an NPC the
/// zone spawns) and 2 (one it does not).
const ZONE_SPAWN: [(&str, &str); 3] = [
    (
        "zones/synthetic.cszsrv",
        "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
         [[spawn]]\ntemplate = 1\nposition = [20.0, 0.0, 12.0]\nmove = 'stand'\nrespawn_mode = 'never'\n",
    ),
    (
        "tables/npc_templates.toml",
        "[[row]]\nid = 1\nkind = 'npc'\nname = 'npc.keeper'\n[[row]]\nid = 2\nkind = 'npc'\nname = 'npc.absent'\n",
    ),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\nhp_max = 100\naggression = 'passive'\n[[row]]\nid = 2\nhp_max = 100\naggression = 'passive'\n",
    ),
];

fn placement_start(placements: &str, events: &str) -> String {
    format!("[session.start]\n{CHARACTER}\n{placements}\n{events}")
}

/// Q-1731: a player placement with no position stands out of the replay's view, at the zone's start point.
#[test]
fn q1731_player_without_position_stands_at_the_zone_start_point() {
    let temp = tempfile::tempdir().unwrap();
    let start = placement_start(
        "[[session.start.placements]]\nid = 'far'\nkind = 'player'\nname = 'Far Player'\n",
        "",
    );
    let local = replay(temp.path(), &start).unwrap();
    let zone = &local.content().hosted_zones.get(&1).unwrap().data.start;
    assert_eq!(zone.position, [7.0, 0.25, 7.0]);
    let bot = local.players.get("far").unwrap();
    let stored = local
        .runtime
        .block_on(local.server.storage().load_character(bot.character).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        (stored.state.position, stored.state.heading),
        (zone.position, zone.heading)
    );
    let [x, _, z] = bot.enter.position;
    assert_eq!([x, z], [7.0, 7.0]);
    local.shutdown().unwrap();
}

/// Q-2312 (REF-020A): a player placement with no position is never shown to the replay's client, wherever the
/// character stands: on the zone's start point, where the server spawns it and so shows it to the character, the
/// replay's link keeps its spawn from the client, while a player placed with a position is still shown. Its line, a
/// whisper sent with its name, reaches the client.
#[test]
fn ref_020a_q2312_a_positionless_player_on_the_start_point_is_hidden_and_a_placed_one_shown() {
    use crate::capture::session::traffic::{HiddenPlayers, Link, player_spawn};
    let temp = tempfile::tempdir().unwrap();
    let on_start = CHARACTER.replace("position = [5, 0, 5]", "position = [7, 0, 7]");
    let start = format!(
        "[session.start]\n{on_start}\n\
         [[session.start.placements]]\nid = 'hidden'\nkind = 'player'\nname = 'Replay Hidden'\n\
         [[session.start.placements]]\nid = 'near'\nkind = 'player'\nname = 'Near Player'\nahead = 1\n"
    );
    let local = replay(temp.path(), &start).unwrap();
    let (hidden, near) = (
        local.players["hidden"].enter.entity,
        local.players["near"].enter.entity,
    );
    assert_eq!(local.hidden_players, BTreeSet::from([hidden]));
    let (bot, enter, entry) = local.runtime.block_on(login_own(&local));
    // The character stands with the positionless player on the start point: the server shows it both players.
    let [x, _, z] = enter.position;
    assert_eq!([x, z], [7.0, 7.0]);
    let spawns: BTreeMap<_, _> = entry
        .entities
        .iter()
        .map(|spawn| (spawn.id, (spawn.name.clone(), spawn.position)))
        .collect();
    assert!(
        spawns.contains_key(&hidden) && spawns.contains_key(&near),
        "{spawns:?}"
    );
    // The replay's link, as the replay's client reads through it, keeps the hidden player's spawn back.
    let link = Link::new(
        crate::net::NetSessionPort::new(crate::net::realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap())
            .unwrap(),
        false,
    );
    link.borrow_mut().hidden = HiddenPlayers::new(local.hidden_players.iter().copied());
    link.borrow_mut().start();
    let admitted: Vec<_> = spawns
        .iter()
        .filter_map(|(&id, (name, position))| {
            link.borrow_mut()
                .admit(player_spawn(id, name, *position))
                .map(|_| (id, name.clone()))
        })
        .collect();
    assert_eq!(admitted, [(near, "Near Player".to_owned())]);
    // Its whisper still reaches the client, with its name.
    let mut own = Own {
        bot,
        entity: enter.entity,
    };
    own.fire(
        &local,
        Event::Whisper {
            from: "Replay Hidden".into(),
            text: "A whisper".into(),
        },
    )
    .unwrap();
    let whisper = own.receives(&local, "the hidden player's whisper", |message| match message {
        ServerMessage::ChatReceive(chat) if chat.text == "A whisper" => Some(chat.clone()),
        _ => None,
    });
    let line = crate::front::session::SessionEvent::WorldMessage(
        crate::session::messages::ServerMessage::ChatReceive {
            channel: crate::session::messages::ChatChannel::Whisper,
            from_id: whisper.from_id,
            from: whisper.from.clone(),
            text: whisper.text.clone(),
            sender: None,
            to: None,
        },
    );
    assert_eq!(link.borrow_mut().admit(line.clone()), Some(line));
    assert_eq!(whisper.from, "Replay Hidden");
    local.shutdown().unwrap();
}

/// Q-1731: an npc placement with a template and no position is the zone's own spawn of that template: the placement
/// binds to it (nothing new is spawned) with its own position and heading. A zone without such a spawn refuses the
/// capture, naming the placement and template.
#[test]
fn q1731_npc_without_position_binds_to_the_zone_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let keeper = "[[session.start.placements]]\nid = 'keeper'\nkind = 'npc'\ntemplate = 1\n";
    let local = replay_files(
        &temp.path().join("bound"),
        &placement_start(keeper, ""),
        (None, "per_level"),
        &ZONE_SPAWN,
    )
    .unwrap();
    let (_, zone) = local.replay.unwrap();
    let (spawned, position) = local
        .runtime
        .block_on(zone_spawn(&local.server, local.world, zone, 1))
        .unwrap();
    let placed = local.spawn(&keeper_placement(), [5.0, 0.0, 5.0], 1.0).unwrap();
    assert_eq!((placed.id, placed.position), (spawned, position));
    let [x, _, z] = position;
    assert_eq!([x, z], [20.0, 12.0]);
    // The spawn's own heading, not the character's.
    let (_, _, heading) = local
        .runtime
        .block_on(local.server.adopt_zone_npc_for_test(local.world, zone, 1))
        .unwrap();
    assert_eq!(placed.heading, heading);
    assert_ne!(placed.heading, 1.0);
    local.shutdown().unwrap();

    let error = replay_files(
        &temp.path().join("absent"),
        &placement_start(&keeper.replace("template = 1", "template = 2"), ""),
        (None, "per_level"),
        &ZONE_SPAWN,
    )
    .err()
    .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(
        error.to_string(),
        "placement \"keeper\": the replay zone has no spawn of template 2"
    );
}

/// Q-1993: replays a start in zone 1 with `facings` (its `[[session.start.npc_facing]]` entries) on a release whose zone 1
/// server file holds `spawns` (its `[[spawn]]` rows after the start point).
fn facing_replay(root: &Path, facings: &str, spawns: &str) -> Result<Embedded> {
    let zone = format!("format = 1\nstart = {{ position = [7.0, 0.25, 7.0], heading = 0.0 }}\n{spawns}");
    let [_, templates, combat] = ZONE_SPAWN;
    replay_files(
        root,
        &placement_start("", facings),
        (None, "per_level"),
        &[("zones/synthetic.cszsrv", &zone), templates, combat],
    )
}

/// The keeper's spawn row: template 1 standing at [20, 12], its heading `heading`.
fn keeper_spawn(heading: &str) -> String {
    format!(
        "[[spawn]]\ntemplate = 1\nposition = [20.0, 0.0, 12.0]\nmove = 'stand'\nrespawn_mode = 'never'\n{heading}\n"
    )
}

/// An `[[npc_facing]]` entry for template 1 at `at`, facing `heading` radians.
fn npc_facing(at: &str, heading: f32) -> String {
    format!("[[session.start.npc_facing]]\ntemplate = 1\nat = {at}\nheading = {heading:?}\n")
}

/// The heading the replay's server gives zone 1's spawn of template 1.
fn keeper_heading(local: &Embedded) -> f32 {
    let (_, zone) = local.replay.unwrap();
    let (_, _, heading) = local
        .runtime
        .block_on(local.server.adopt_zone_npc_for_test(local.world, zone, 1))
        .unwrap();
    heading
}

/// Q-1993 (REF-030): an `[[npc_facing]]` entry gives the start zone's spawn of its template at its `at` (within 0.5 m)
/// that heading in place of the server's random draw, through the replay's copy of the release, and the setup notes
/// it; without the entry the spawn keeps its random draw. A spawn whose heading the release fixes takes the entry's
/// too, and the note gives the release's heading.
#[test]
fn q1993_npc_facing_gives_the_matching_spawn_its_heading() {
    let temp = tempfile::tempdir().unwrap();
    let local = facing_replay(
        &temp.path().join("faced"),
        &npc_facing("[20.3, 11.65]", 2.25),
        &keeper_spawn(""),
    )
    .unwrap();
    assert_eq!(keeper_heading(&local), 2.25);
    let spawn = &local.content().hosted_zones.get(&1).unwrap().data.spawns[0];
    assert_eq!(spawn.heading, SpawnHeading::Radians(2.25));
    assert!(local.release_hash.is_some());
    assert!(
        local.notes.iter().any(|note| note
            == "session.start.npc_facing entry 1 (template 1 at [20.3, 11.65]): zone 1's spawn row 1 faces 2.25 rad \
                in place of its random draw (Q-1993)"),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();

    // A spawn fixed by an area with no extent (a point rect, as converted data writes it, or a circle of radius 0)
    // is matched as one with a `position`.
    for (case, area) in [
        ("point-rect", "area = { rect = [20.0, 12.0, 20.0, 12.0] }"),
        ("point-circle", "area = { circle = [20.0, 12.0, 0.0] }"),
    ] {
        let spawn = keeper_spawn("").replace("position = [20.0, 0.0, 12.0]", area);
        let local = facing_replay(
            &temp.path().join(case),
            &npc_facing("[20.3, 11.65]", 2.25),
            &spawn,
        )
        .unwrap();
        assert_eq!(keeper_heading(&local), 2.25, "{case}");
        local.shutdown().unwrap();
    }

    // Without the entry the server runs the release as it is, and the spawn faces its own draw.
    let local = facing_replay(&temp.path().join("random"), "", &keeper_spawn("")).unwrap();
    let spawn = &local.content().hosted_zones.get(&1).unwrap().data.spawns[0];
    assert_eq!(spawn.heading, SpawnHeading::Random);
    assert!(local.release_hash.is_none());
    let drawn = keeper_heading(&local);
    assert!((0.0..std::f32::consts::TAU).contains(&drawn), "{drawn}");
    assert_ne!(drawn, 2.25);
    local.shutdown().unwrap();

    // A heading the release fixes is replaced too; a heading past a whole turn is the same facing within it.
    let local = facing_replay(
        &temp.path().join("fixed"),
        &npc_facing("[20, 12]", 2.25 + std::f32::consts::TAU),
        &keeper_spawn("heading = 0.5"),
    )
    .unwrap();
    let heading = keeper_heading(&local);
    assert!((heading - 2.25).abs() < 1e-5, "{heading}");
    assert!(
        local
            .notes
            .iter()
            .any(|note| note.starts_with("session.start.npc_facing entry 1 ")
                && note.ends_with("in place of the release's heading 0.5 (Q-1993)")),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
}

/// Q-1993 (REF-030): an `[[npc_facing]]` entry must name one spawn row of the start zone: none with its template and a
/// fixed position within 0.5 m of its `at` (an area spawn has none), two such rows, or a row an earlier entry faces is
/// a setup error naming the entry.
#[test]
fn q1993_npc_facing_matching_no_spawn_or_two_is_a_setup_error() {
    let temp = tempfile::tempdir().unwrap();
    let area = "[[spawn]]\ntemplate = 1\narea = { rect = [18.0, 10.0, 22.0, 14.0] }\n";
    for (case, facings, spawns, expected) in [
        (
            "far",
            npc_facing("[20.4, 12.4]", 1.0),
            keeper_spawn(""),
            "session.start.npc_facing entry 1 (template 1 at [20.4, 12.4]): zone 1 has no spawn of template 1 with \
             a fixed position within 0.5 m of it (Q-1993)",
        ),
        (
            "template",
            npc_facing("[20, 12]", 1.0).replace("template = 1", "template = 2"),
            keeper_spawn(""),
            "session.start.npc_facing entry 1 (template 2 at [20, 12]): zone 1 has no spawn of template 2 with a \
             fixed position within 0.5 m of it (Q-1993)",
        ),
        (
            "area",
            npc_facing("[20, 12]", 1.0),
            area.to_owned(),
            "session.start.npc_facing entry 1 (template 1 at [20, 12]): zone 1 has no spawn of template 1 with a \
             fixed position within 0.5 m of it (Q-1993)",
        ),
        (
            "two",
            npc_facing("[20, 12]", 1.0),
            format!(
                "{}{}",
                keeper_spawn(""),
                keeper_spawn("").replace("[20.0, 0.0, 12.0]", "[20.4, 0.0, 12.0]")
            ),
            "session.start.npc_facing entry 1 (template 1 at [20, 12]): 2 spawns of zone 1 (rows 1, 2) have \
             template 1 and a fixed position within 0.5 m of it; an entry must name one (Q-1993)",
        ),
        (
            "again",
            format!("{}{}", npc_facing("[20, 12]", 1.0), npc_facing("[20.1, 12]", 2.0)),
            keeper_spawn(""),
            "session.start.npc_facing entry 2 (template 1 at [20.1, 12]): zone 1's spawn row 1 is faced by an \
             earlier entry (Q-1993)",
        ),
    ] {
        let error = facing_replay(&temp.path().join(case), &facings, &spawns)
            .err()
            .unwrap_or_else(|| panic!("{case}: the entry must be refused"));
        assert!(!error.is::<PrerequisiteMissing>(), "{case}: {error}");
        assert_eq!(error.to_string(), expected, "{case}");
    }
}

/// An `[[npc_pose]]` entry for template 1 at `at`, showing frame 4 of idle clip 2 at the capture's first checkpoint.
fn npc_pose(at: &str) -> String {
    format!("[[session.start.npc_pose]]\ntemplate = 1\nat = {at}\nclip = 2\nframe = 4\n")
}

/// Q-2029 (REF-033): an `[[npc_pose]]` entry names the start zone's spawn of its template within 0.5 m of its `at`, as
/// a facing does: the setup notes it and gives the replay's client the row's fixed point to find the NPC at, and the
/// server runs the release as it is. None such, two such, or a row an earlier entry poses is a setup error naming the
/// entry.
#[test]
fn q2029_npc_pose_names_one_spawn_row_else_a_setup_error() {
    let temp = tempfile::tempdir().unwrap();
    let local = facing_replay(
        &temp.path().join("posed"),
        &npc_pose("[20.3, 11.65]"),
        &keeper_spawn(""),
    )
    .unwrap();
    assert_eq!(local.npc_pose_points, [[20.0, 12.0]]);
    assert!(
        local.release_hash.is_none(),
        "the server runs the release as it is"
    );
    assert!(
        local.notes.iter().any(|note| note
            == "session.start.npc_pose entry 1 (template 1 at [20.3, 11.65]): zone 1's spawn row 1 plays clip 2 of \
                its idle binding alone, with no draws, showing frame 4 in the frame compared at the capture's first \
                checkpoint (Q-2029)"),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
    let local = facing_replay(&temp.path().join("none"), "", &keeper_spawn("")).unwrap();
    assert!(local.npc_pose_points.is_empty());
    local.shutdown().unwrap();

    for (case, poses, spawns, expected) in [
        (
            "far",
            npc_pose("[20.4, 12.4]"),
            keeper_spawn(""),
            "session.start.npc_pose entry 1 (template 1 at [20.4, 12.4]): zone 1 has no spawn of template 1 with a \
             fixed position within 0.5 m of it (Q-2029)",
        ),
        (
            "template",
            npc_pose("[20, 12]").replace("template = 1", "template = 2"),
            keeper_spawn(""),
            "session.start.npc_pose entry 1 (template 2 at [20, 12]): zone 1 has no spawn of template 2 with a fixed \
             position within 0.5 m of it (Q-2029)",
        ),
        (
            "two",
            npc_pose("[20, 12]"),
            format!(
                "{}{}",
                keeper_spawn(""),
                keeper_spawn("").replace("[20.0, 0.0, 12.0]", "[20.4, 0.0, 12.0]")
            ),
            "session.start.npc_pose entry 1 (template 1 at [20, 12]): 2 spawns of zone 1 (rows 1, 2) have template 1 \
             and a fixed position within 0.5 m of it; an entry must name one (Q-2029)",
        ),
        (
            "again",
            format!("{}{}", npc_pose("[20, 12]"), npc_pose("[20.1, 12]")),
            keeper_spawn(""),
            "session.start.npc_pose entry 2 (template 1 at [20.1, 12]): zone 1's spawn row 1 is posed by an earlier \
             entry (Q-2029)",
        ),
    ] {
        let error = facing_replay(&temp.path().join(case), &poses, &spawns)
            .err()
            .unwrap_or_else(|| panic!("{case}: the entry must be refused"));
        assert!(!error.is::<PrerequisiteMissing>(), "{case}: {error}");
        assert_eq!(error.to_string(), expected, "{case}");
    }
}

/// A synthetic replay of zone 1 with `spawns`, whose start holds `placements` and the `[[npc_pose]]` entries `poses`.
fn pose_replay(root: &Path, placements: &str, poses: &str, spawns: &str) -> Result<Embedded> {
    let zone = format!("format = 1\nstart = {{ position = [7.0, 0.25, 7.0], heading = 0.0 }}\n{spawns}");
    let [_, templates, combat] = ZONE_SPAWN;
    replay_files(
        root,
        &placement_start(placements, poses),
        (None, "per_level"),
        &[("zones/synthetic.cszsrv", &zone), templates, combat],
    )
}

/// A held npc placement `id` of template 1, at `place` (a `ground` or `ahead` line).
fn placed_npc(id: &str, place: &str) -> String {
    format!("[[session.start.placements]]\nid = '{id}'\nkind = 'npc'\ntemplate = 1\n{place}\nhold = true\n")
}

/// Q-2032 (Q-2029, REF-033): an `[[npc_pose]]` entry also names an NPC the start places: an npc placement of its
/// template that the replay places within 0.5 m of its `at`, from the start's character (here at [5, 5] facing 0, so
/// `ahead = 1` stands at [5, 6]). The setup gives the client the placement's place to find the NPC at and notes it. A
/// placement and a spawn row there, two placements there, or a placement an earlier entry poses, is a setup error
/// naming the entry.
#[test]
fn q2032_npc_pose_names_a_placed_npc_else_a_setup_error() {
    let temp = tempfile::tempdir().unwrap();
    let local = pose_replay(
        &temp.path().join("placed"),
        &placed_npc("clerk", "ahead = 1"),
        &npc_pose("[5, 6.3]"),
        &keeper_spawn(""),
    )
    .unwrap();
    assert_eq!(local.npc_pose_points, [[5.0, 6.0]]);
    assert!(
        local.notes.iter().any(|note| note
            == "session.start.npc_pose entry 1 (template 1 at [5, 6.3]): the placement \"clerk\" plays clip 2 of its \
                idle binding alone, with no draws, showing frame 4 in the frame compared at the capture's first \
                checkpoint (Q-2029)"),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
    // A placement elsewhere leaves the spawn row the entry's.
    let local = pose_replay(
        &temp.path().join("row"),
        &placed_npc("clerk", "ahead = 1"),
        &npc_pose("[20, 12]"),
        &keeper_spawn(""),
    )
    .unwrap();
    assert_eq!(local.npc_pose_points, [[20.0, 12.0]]);
    local.shutdown().unwrap();

    for (case, placements, poses, spawns, expected) in [
        (
            "both",
            placed_npc("clerk", "ahead = 1"),
            npc_pose("[5, 6]"),
            keeper_spawn("").replace("[20.0, 0.0, 12.0]", "[5.0, 0.0, 6.2]"),
            "session.start.npc_pose entry 1 (template 1 at [5, 6]): the placement \"clerk\" and zone 1's spawn row 1 \
             have template 1 within 0.5 m of it; an entry must name one (Q-2029)",
        ),
        (
            "two",
            format!(
                "{}{}",
                placed_npc("clerk", "ahead = 1"),
                placed_npc("porter", "ground = [5.3, 6]")
            ),
            npc_pose("[5, 6]"),
            keeper_spawn(""),
            "session.start.npc_pose entry 1 (template 1 at [5, 6]): 2 placements (\"clerk\", \"porter\") of template \
             1 stand within 0.5 m of it; an entry must name one (Q-2029)",
        ),
        (
            "again",
            placed_npc("clerk", "ahead = 1"),
            format!("{}{}", npc_pose("[5, 6]"), npc_pose("[5.1, 6]")),
            keeper_spawn(""),
            "session.start.npc_pose entry 2 (template 1 at [5.1, 6]): the placement \"clerk\" is posed by an earlier \
             entry (Q-2029)",
        ),
        (
            "neither",
            placed_npc("clerk", "ahead = 1"),
            npc_pose("[5, 7]"),
            keeper_spawn(""),
            "session.start.npc_pose entry 1 (template 1 at [5, 7]): zone 1 has no spawn of template 1 with a fixed \
             position within 0.5 m of it (Q-2029)",
        ),
    ] {
        let error = pose_replay(&temp.path().join(case), &placements, &poses, &spawns)
            .err()
            .unwrap_or_else(|| panic!("{case}: the entry must be refused"));
        assert!(!error.is::<PrerequisiteMissing>(), "{case}: {error}");
        assert_eq!(error.to_string(), expected, "{case}");
    }
}

/// Q-2032 (Q-1993): an `[[npc_facing]]` entry also names an NPC the start places, as an `[[npc_pose]]` entry does:
/// the npc placement of its template that the replay places within 0.5 m of its `at`. The placement here gives its own
/// heading, 90°, along which it stands 1 m from the character (at [5, 5]), at [6, 5]; the entry's heading replaces it
/// where the replay spawns the NPC, which still stands there, and the setup notes it. No copy of the release is needed.
/// Without the entry the NPC keeps the placement's heading. A placement and a spawn row there, two placements there,
/// or a placement an earlier entry faces, is a setup error naming the entry.
#[test]
fn q2032_npc_facing_faces_a_placed_npc_else_a_setup_error() {
    let temp = tempfile::tempdir().unwrap();
    let clerk = Placement {
        id: "clerk".into(),
        kind: PlacementKind::Npc,
        template: Some(1),
        ahead: Some(1.0),
        heading: Some(90.0),
        hold: true,
        ..Default::default()
    };
    let placed = placed_npc("clerk", "ahead = 1\nheading = 90");
    let local = pose_replay(
        &temp.path().join("faced"),
        &placed,
        &npc_facing("[6, 5.2]", 2.25),
        &keeper_spawn(""),
    )
    .unwrap();
    assert_eq!(
        local.faced_placements,
        BTreeMap::from([("clerk".to_owned(), 2.25)])
    );
    assert!(
        local.release_hash.is_none(),
        "the server runs the release as it is"
    );
    assert!(
        local.notes.iter().any(|note| note
            == "session.start.npc_facing entry 1 (template 1 at [6, 5.2]): the placement \"clerk\" faces 2.25 rad in \
                place of its heading 90° (Q-1993, Q-2032)"),
        "{:?}",
        local.notes
    );
    let mut own = Own::enter(&local);
    let spawned = local.spawn(&clerk, [5.0, 0.0, 5.0], 0.0).unwrap();
    assert_eq!(spawned.heading, 2.25);
    let [x, _, z] = spawned.position;
    assert!(
        (x - 6.0).abs() < 1e-5 && (z - 5.0).abs() < 1e-5,
        "{:?}",
        spawned.position
    );
    let seen = own.receives(&local, "the faced NPC's EntitySpawn", |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == spawned.id => Some(spawn.heading),
        _ => None,
    });
    assert_eq!(seen, 2.25);
    local.shutdown().unwrap();
    let local = pose_replay(&temp.path().join("unfaced"), &placed, "", &keeper_spawn("")).unwrap();
    assert!(local.faced_placements.is_empty());
    let spawned = local.spawn(&clerk, [5.0, 0.0, 5.0], 0.0).unwrap();
    assert_eq!(spawned.heading, std::f32::consts::FRAC_PI_2);
    local.shutdown().unwrap();

    for (case, placements, facings, spawns, expected) in [
        (
            "both",
            placed_npc("clerk", "ahead = 1"),
            npc_facing("[5, 6]", 1.0),
            keeper_spawn("").replace("[20.0, 0.0, 12.0]", "[5.0, 0.0, 6.2]"),
            "session.start.npc_facing entry 1 (template 1 at [5, 6]): the placement \"clerk\" and zone 1's spawn row 1 \
             have template 1 within 0.5 m of it; an entry must name one (Q-1993)",
        ),
        (
            "two",
            format!(
                "{}{}",
                placed_npc("clerk", "ahead = 1"),
                placed_npc("porter", "ground = [5.3, 6]")
            ),
            npc_facing("[5, 6]", 1.0),
            keeper_spawn(""),
            "session.start.npc_facing entry 1 (template 1 at [5, 6]): 2 placements (\"clerk\", \"porter\") of \
             template 1 stand within 0.5 m of it; an entry must name one (Q-1993)",
        ),
        (
            "again",
            placed_npc("clerk", "ahead = 1"),
            format!("{}{}", npc_facing("[5, 6]", 1.0), npc_facing("[5.1, 6]", 2.0)),
            keeper_spawn(""),
            "session.start.npc_facing entry 2 (template 1 at [5.1, 6]): the placement \"clerk\" is faced by an earlier \
             entry (Q-1993)",
        ),
        (
            "neither",
            placed_npc("clerk", "ahead = 1"),
            npc_facing("[5, 7]", 1.0),
            keeper_spawn(""),
            "session.start.npc_facing entry 1 (template 1 at [5, 7]): zone 1 has no spawn of template 1 with a fixed \
             position within 0.5 m of it (Q-1993)",
        ),
    ] {
        let error = pose_replay(&temp.path().join(case), &placements, &facings, &spawns)
            .err()
            .unwrap_or_else(|| panic!("{case}: the entry must be refused"));
        assert!(!error.is::<PrerequisiteMissing>(), "{case}: {error}");
        assert_eq!(error.to_string(), expected, "{case}");
    }
}

fn keeper_placement() -> Placement {
    Placement {
        id: "keeper".into(),
        kind: PlacementKind::Npc,
        template: Some(1),
        ..Default::default()
    }
}

/// The NPC's tick of its last AI action: it moves on while the zone runs its AI, and stays while the NPC is held.
fn last_action(local: &Embedded, zone: u16, id: EntityId) -> u64 {
    match local
        .runtime
        .block_on(
            local
                .server
                .test_combat(local.world, zone, CombatTestCommand::InspectBrain(id)),
        )
        .unwrap()
    {
        CombatTestReply::Brain { last_action, .. } => last_action,
        reply => panic!("unexpected reply {reply:?}"),
    }
}

/// Q-1731, REF-020A: the replay's server events drive a bound zone spawn as they drive a replay spawn: the setup is
/// not skipped, and `remote_move` and `remote_turn` move and turn the zone's own NPC. A placement's `hold` keeps the
/// bound NPC in place, and without it the NPC goes back to its own behaviour.
#[test]
fn q1731_server_events_drive_a_bound_zone_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let events = "[[session.start.server_events]]\nt = 0\nevent = 'remote_move'\nentity = 'keeper'\nx = 18\nz = 10\n\
                  [[session.start.server_events]]\nt = 1\nevent = 'remote_turn'\nentity = 'keeper'\nheading = 90\n";
    let local = replay_files(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'keeper'\nkind = 'npc'\ntemplate = 1\nhold = true\n",
            events,
        ),
        (None, "per_level"),
        &ZONE_SPAWN,
    )
    .unwrap();
    let (_, zone) = local.replay.unwrap();
    let mut held = keeper_placement();
    held.hold = true;
    let keeper = local.spawn(&held, [5.0, 0.0, 5.0], 0.0).unwrap();
    let id = keeper.id;
    let mut placed = BTreeMap::from([("keeper".to_owned(), keeper)]);
    let fire = |placed: &mut BTreeMap<String, Placed>, event: Event| {
        local.fire(
            &event,
            EventContext {
                zone: 1,
                progress: (2, 0),
                heading: 0.0,
                own: 0,
                tick: 0,
                placed,
                index: 0,
            },
        )
    };
    fire(
        &mut placed,
        Event::RemoteMove {
            entity: "keeper".into(),
            x: 18.0,
            z: 10.0,
            speed: None,
            kind: None,
        },
    )
    .unwrap();
    let (moved, position) = local
        .runtime
        .block_on(zone_spawn(&local.server, local.world, zone, 1))
        .unwrap();
    assert_eq!(moved, id);
    let [x, _, z] = position;
    assert_eq!([x, z], [18.0, 10.0]);
    fire(
        &mut placed,
        Event::RemoteTurn {
            entity: "keeper".into(),
            heading: 90.0,
        },
    )
    .unwrap();
    let (_, _, heading) = local
        .runtime
        .block_on(local.server.adopt_zone_npc_for_test(local.world, zone, 1))
        .unwrap();
    assert!((heading - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{heading}");

    // Held: the zone runs no AI for it. Released: its AI acts again on the next ticks. The replay's server keeps the
    // replay's clock (Q-2023): the test moves it on.
    let before = last_action(&local, zone, id);
    local.runtime.advance_by(Duration::from_millis(500)).unwrap();
    assert_eq!(last_action(&local, zone, id), before);
    local.spawn(&keeper_placement(), [5.0, 0.0, 5.0], 0.0).unwrap();
    let start = local.runtime.now();
    while last_action(&local, zone, id) == before {
        assert!(
            local.runtime.now() < start + Duration::from_secs(5),
            "the unheld zone spawn stayed held"
        );
        local.runtime.advance_by(Duration::from_millis(50)).unwrap();
    }
    local.shutdown().unwrap();
}

/// LIM-001: a party of eight (seven placed members and the capture's own client) all connect from the loopback
/// address; the replay's server admits every one.
#[test]
fn ref_020a_party_of_eight_logs_every_member_in() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(
        temp.path(),
        &placement_start("[session.start.party]\nsize = 8\n", ""),
    )
    .unwrap();
    assert_eq!(local.players.len(), 7);
    assert!(local.players.values().all(|bot| bot.party));
    local.shutdown().unwrap();
}

/// LIM-001: the loopback run's limits admit each bot's login and world connections and the client's own, and keep
/// a higher configured limit.
#[test]
fn ref_020a_replay_limits_admit_every_loopback_connection() {
    let mut limits = LimitsConfig::default();
    replay_limits(&mut limits, 7);
    assert!(limits.max_connections_per_ip >= 16, "{limits:?}");
    assert!(limits.new_connections_per_ip_per_minute >= 16, "{limits:?}");
    let mut limits = LimitsConfig {
        max_connections_per_ip: 50,
        new_connections_per_ip_per_minute: 60,
        ..LimitsConfig::default()
    };
    replay_limits(&mut limits, 7);
    assert_eq!(
        (
            limits.max_connections_per_ip,
            limits.new_connections_per_ip_per_minute
        ),
        (50, 60)
    );
}

/// REF-030 (Q-1980): the replay creates and logs in its character with the start's `character.name`; without one it
/// seeds a generated name; a name the release's character creation refuses is a setup error naming the key.
#[test]
fn q1980_replay_character_takes_the_start_name() {
    let start = |name: &str| format!("[session.start]\n{CHARACTER}{name}");
    let stored_name = |local: &Embedded| {
        let (id, _) = local.replay.unwrap();
        local
            .runtime
            .block_on(local.server.storage().load_character(id).unwrap())
            .unwrap()
            .unwrap()
            .name
    };
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &start("name = 'SyntheticHero'\n")).unwrap();
    assert_eq!(local.character_name, "SyntheticHero");
    assert_eq!(stored_name(&local), "SyntheticHero");
    local.shutdown().unwrap();

    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &start("")).unwrap();
    assert_ne!(local.character_name, "SyntheticHero");
    assert!(local.character_name.starts_with('R'), "{}", local.character_name);
    assert_eq!(stored_name(&local), local.character_name);
    local.shutdown().unwrap();

    // The synthetic release keeps the default rule: 1 to 20 ASCII letters and digits.
    for name in ["Two Words", "Nameline21CharsLong01"] {
        let temp = tempfile::tempdir().unwrap();
        let error = replay(temp.path(), &start(&format!("name = '{name}'\n")))
            .err()
            .unwrap_or_else(|| panic!("{name:?} must be refused"))
            .to_string();
        assert!(
            error.contains("session.start.character.name") && error.contains(name),
            "{name}: {error}"
        );
    }
}

/// Q-1731: `character` names the capture's own character as a killer, target, entity or sender.
#[test]
fn q1731_character_names_the_capture_own_character() {
    let temp = tempfile::tempdir().unwrap();
    let start = placement_start(
        "[[session.start.placements]]\nid = 'friend'\nkind = 'player'\nname = 'Friend'\nground = [6, 6]\n",
        "",
    );
    let local = replay(temp.path(), &start).unwrap();
    let own: EntityId = 77;
    let friend = Placed::player(local.players.get("friend").unwrap());
    let placed = BTreeMap::from([("friend".to_owned(), friend)]);
    assert_eq!(placed_entity("character", own, &placed).unwrap(), own);
    assert_eq!(placed_entity("self", own, &placed).unwrap(), own);
    assert_ne!(placed_entity("friend", own, &placed).unwrap(), own);
    assert!(placed_entity("stranger", own, &placed).is_err());
    let (character, _) = local.replay.unwrap();
    assert_eq!(local.victim(Some("character")).unwrap(), character);
    assert_eq!(local.victim(None).unwrap(), character);
    assert_eq!(
        local.victim(Some("friend")).unwrap(),
        local.players.get("friend").unwrap().character
    );
    assert_eq!(local.sender("character"), Some(local.character_name.clone()));
    assert_eq!(local.sender("friend").as_deref(), Some("Friend"));
    assert_eq!(local.sender("stranger"), None);
    local.shutdown().unwrap();
}

/// Q-1731: `notice_top` sends its `text` with the sender's name, as an unnamed top notice: the line shown is the text.
#[test]
fn q1731_notice_top_carries_its_sender() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &placement_start("", "")).unwrap();
    let profile = &local.content().profile;
    let event = Event::NoticeTop {
        text: "A notice".into(),
        kind: None,
        from: Some("character".into()),
    };
    let ServerMessage::Notice(notice) = presentation(
        &event,
        profile,
        1,
        (Some("Sender".into()), Opened::default(), None),
    )
    .unwrap() else {
        panic!("not a notice")
    };
    assert_eq!(
        (notice.literal.as_deref(), notice.from.as_deref()),
        (Some("A notice"), Some("Sender"))
    );
    let ServerMessage::Notice(unnamed) =
        presentation(&event, profile, 1, (None, Opened::default(), None)).unwrap()
    else {
        panic!("not a notice")
    };
    assert_eq!(unnamed.kind, notice.kind);
    assert_eq!(unnamed.from, None);
    local.shutdown().unwrap();
}

/// REF-020A, HUD-138 (Q-2209): a `logos_shout` is sent as the profile's ticker kind, the first by name, whatever a
/// kind is called or whether it is `named`; without one, as the literal `logos_shout`. The line is composed whole,
/// `<name> : <text>` (the text alone without a sender), and no `from` travels for the HUD to add again.
#[test]
fn ref_020a_hud_138_q2209_logos_shout_is_a_whole_ticker_line() {
    fn shout(notices: &str, from: Option<&str>, text: &str) -> Result<cs_proto::Notice> {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='shout'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with("profile/hud.toml", notices);
        let profile = cs_profile::Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap();
        let event = Event::LogosShout {
            from: from.map(Into::into),
            text: text.into(),
        };
        match presentation(&event, &profile, 1, (None, Opened::default(), None))? {
            ServerMessage::Notice(notice) => Ok(notice),
            _ => panic!("not a notice"),
        }
    }
    let sent = |notices, from| {
        let notice = shout(notices, from, "A shout").unwrap();
        assert_eq!((notice.text, notice.args.len(), notice.from), (None, 0, None));
        (notice.kind, notice.literal.unwrap())
    };
    const TICKER: &str = "[notices.ticker]\nshow = 'ticker'\n";
    assert_eq!(
        sent(TICKER, Some("Shouter")),
        ("ticker".into(), "Shouter : A shout".into())
    );
    assert_eq!(sent(TICKER, None), ("ticker".into(), "A shout".into()));
    // No ticker kind: the literal kind, shown as an unknown kind.
    let top = "[notices.top]\nshow = 'top'\n";
    assert_eq!(
        sent(top, Some("Shouter")),
        ("logos_shout".into(), "Shouter : A shout".into())
    );
    // A kind called `logos_shout` is no ticker; a `named` ticker gets no preference and the line as it is.
    let several = "[notices.logos_shout]\nshow = 'banner'\n[notices.b_named]\nshow = 'ticker'\nnamed = true\n\
                   [notices.c_plain]\nshow = 'ticker'\n";
    assert_eq!(
        sent(several, Some("Shouter")),
        ("b_named".into(), "Shouter : A shout".into())
    );
    assert_eq!(sent(several, None), ("b_named".into(), "A shout".into()));
    // The whole line must fit the notice's 512-byte literal.
    let longest = "x".repeat(512);
    assert_eq!(
        shout(TICKER, None, &longest).unwrap().literal,
        Some(longest.clone())
    );
    let name = "n".repeat(32);
    assert!(shout(TICKER, Some(&name), &longest[..512 - 35]).is_ok());
    assert!(shout(TICKER, Some(&name), &longest[..512 - 34]).is_err());
}

/// A profile of the `hud` part alone with `notices` as its `profile/hud.toml`.
fn hud_profile(notices: &str) -> cs_profile::Profile {
    let source = cs_profile::MemorySource::new()
        .with(
            cs_profile::MANIFEST_ID,
            "name='notices'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
        )
        .with("profile/hud.toml", notices);
    cs_profile::Profile::load(
        &source,
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    )
    .unwrap()
}

/// REF-020A (Q-2304): a `notice_top` sends its text whole, as the setup gives it, wrapper included, in its `kind`, a
/// notice kind of the profile; without one in the first unnamed `show = "top"` kind by name. A kind the profile
/// lacks is refused before the replay logs in, naming the entry and the key.
#[test]
fn ref_020a_q2304_notice_top_sends_its_text_whole_in_its_kind() {
    let profile = hud_profile(
        "[notices.a_named]\nshow = 'top'\nnamed = true\n[notices.b_top]\nshow = 'top'\n\
         [notices.c_top]\nshow = 'top'\n[notices.war]\nshow = 'banner'\n",
    );
    let text = "### Notice : Top notice timing ###";
    let sent = |kind: Option<&str>| {
        let event = Event::NoticeTop {
            text: text.into(),
            kind: kind.map(Into::into),
            from: None,
        };
        match presentation(&event, &profile, 1, (None, Opened::default(), None)).unwrap() {
            ServerMessage::Notice(notice) => {
                assert_eq!((notice.text, notice.args.len(), notice.from), (None, 0, None));
                (notice.kind, notice.literal.unwrap())
            }
            _ => panic!("not a notice"),
        }
    };
    assert_eq!(sent(Some("war")), ("war".into(), text.into()));
    assert_eq!(sent(Some("a_named")), ("a_named".into(), text.into()));
    assert_eq!(sent(None), ("b_top".into(), text.into()));
    let notice = |t, kind: Option<&str>| {
        timed(
            t,
            Event::NoticeTop {
                text: text.into(),
                kind: kind.map(Into::into),
                from: None,
            },
        )
    };
    assert!(notice_kinds(&profile, &[notice(0.0, None), notice(1.0, Some("war"))]).is_ok());
    assert_eq!(
        notice_kinds(&profile, &[notice(0.0, Some("war")), notice(1.5, Some("absent"))])
            .err()
            .unwrap()
            .to_string(),
        "server_events entry 2 at t=1.5: notice_top.kind \"absent\" is no notice kind of the profile (Q-2304)"
    );
}

/// Profile wars for `war_timer`: 5, an event war over zone 2 with no timer, and 3, a nation war over zone 1, whose
/// timer is kind 7 in slot 2: the profile's only timed war.
const TIMED_WARS: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n\
     [[war]]\nid = 3\nname = 'war.nation'\nzones = [1]\ntimer = { kind = 7, slot = 2 }\n",
)];

/// The same wars, with war 5 timed too (kind 9 in slot 0): two timed wars.
const TWO_TIMED_WARS: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\ntimer = { kind = 9 }\n\
     [[war]]\nid = 3\nname = 'war.nation'\nzones = [1]\ntimer = { kind = 7, slot = 2 }\n",
)];

/// The same wars, neither timed.
const UNTIMED_WARS: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n\
     [[war]]\nid = 3\nname = 'war.nation'\nzones = [1]\n",
)];

/// REF-020A (Q-2305, Q-2309): a `war_timer` sends, alone, as `Timer` with its seconds, the WAR-001 `timer` of the war
/// it names, else of the profile's only timed war wherever the character stands, and opens no war. A named war without
/// a timer, and without `war` no timed war or more than one, are refused before the replay logs in.
#[test]
fn ref_020a_q2309_war_timer_sends_the_only_timed_war_or_the_named_one() {
    let temp = tempfile::tempdir().unwrap();
    let timer = |war: &str| {
        format!("[[session.start.server_events]]\nt = 0.5\nevent = 'war_timer'\nseconds = 90\n{war}")
    };
    // The start's war 3 (Q-1733) holds zone 1; standing in zone 2 (war 5's, untimed): war 3's timer, the only one.
    let moved = format!(
        "{}[[session.start.server_events]]\nt = 0.2\nevent = 'zone_change'\nzone = 2\n{}",
        war_start("war = 3\n"),
        timer("")
    );
    let local = replay_files(
        &temp.path().join("only"),
        &moved,
        (None, "per_level"),
        &TIMED_WARS,
    )
    .unwrap();
    let sent_timer = WarTimer { slot: 2, kind: 7 };
    assert_eq!(local.war_timers, BTreeMap::from([(1, sent_timer)]));
    assert_eq!(war_phase(&local, 5), "Closed", "the timer opens no war");
    let opened = Opened {
        timer: Some(sent_timer),
    };
    let war_timer = Event::WarTimer {
        seconds: 90,
        war: None,
    };
    let ServerMessage::Timer(sent) =
        presentation(&war_timer, &local.content().profile, 1, (None, opened, local.war)).unwrap()
    else {
        panic!("not a timer")
    };
    assert_eq!(
        (sent.slot, sent.kind, sent.seconds, sent.value),
        (2, 7, Some(90), None)
    );
    local.shutdown().unwrap();
    // Two timed wars: the named one's timer, not the start's; without a name, refused even though the start names 3.
    let named = format!("{}{}", war_start("war = 3\n"), timer("war = 5\n"));
    let local = replay_files(
        &temp.path().join("named"),
        &named,
        (None, "per_level"),
        &TWO_TIMED_WARS,
    )
    .unwrap();
    assert_eq!(
        local.war_timers,
        BTreeMap::from([(0, WarTimer { slot: 0, kind: 9 })])
    );
    local.shutdown().unwrap();
    let refused = |name: &str, setup: &str, wars: &[(&str, &str)]| {
        replay_files(&temp.path().join(name), setup, (None, "per_level"), wars)
            .err()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        refused(
            "two",
            &format!("{}{}", war_start("war = 3\n"), timer("")),
            &TWO_TIMED_WARS
        ),
        "server_events entry 1 at t=0.5: war_timer: profile wars 5 and 3 both have a timer; name one with war (Q-2309)"
    );
    assert_eq!(
        refused(
            "untimed",
            &format!("{}{}", war_start("war = 3\n"), timer("war = 5\n")),
            &TIMED_WARS
        ),
        "server_events entry 1 at t=0.5: war_timer: profile war 5 has no timer (WAR-001) to send (Q-2309)"
    );
    assert_eq!(
        refused(
            "unknown",
            &format!("{}{}", war_start("war = 3\n"), timer("war = 8\n")),
            &TIMED_WARS
        ),
        "server_events entry 1 at t=0.5: war_timer: war 8 is no war of the profile (Q-2309)"
    );
    assert_eq!(
        refused(
            "none",
            &format!("{}{}", war_start("war = 3\n"), timer("")),
            &UNTIMED_WARS
        ),
        "server_events entry 1 at t=0.5: war_timer: no war of the profile has a timer (WAR-001) (Q-2309)"
    );
}

/// Profile wars: 5, an event war over zone 2, and 3, the only nation war, over zone 1.
const WARS: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n\
     [[war]]\nid = 3\nname = 'war.nation'\nzones = [1]\n",
)];

fn timed(t: f64, event: Event) -> TimedEvent {
    TimedEvent { t, event }
}

fn war_open(war: Option<u16>) -> Event {
    Event::WarOpen { war, minutes: None }
}

fn zone_change(zone: u16) -> Event {
    Event::ZoneChange {
        zone: Zone::Row(zone),
        position: None,
        heading: None,
    }
}

/// Zone 2's arrival table (SVD-030): an area for each nation, nation 1's with its own heading.
const NATION_ARRIVALS: [(&str, &str); 1] = [(
    "tables/respawn_points.toml",
    "[[row]]\nid = 1\nzone = 2\nnation = 1\narea = [40, 40, 42, 42]\nheading = 0.5\n\
     [[row]]\nid = 2\nzone = 2\nnation = 2\narea = [60, 60, 62, 62]\n",
)];

/// REF-030: a `zone_change` without a position lands the character where the zone's own arrival rule puts its nation
/// (each nation in its own area of zone 2's arrival table, not at the zone's start, (16, 16)), facing the arrival's
/// heading unless the event gives one; with a position it lands there.
#[test]
fn ref_030_q_nation_arrival_zone_change_lands_in_the_nations_area() {
    let temp = tempfile::tempdir().unwrap();
    let lands = |name: &str, nation: u8, position: Option<[f32; 3]>, heading: Option<f32>| {
        let start = format!("[session.start]\n{CHARACTER}nation = {nation}\n");
        let root = temp.path().join(name);
        let release = release_roles(
            &root.join("content"),
            (None, "per_level"),
            &NATION_ARRIVALS,
            &[],
            &BTreeMap::from([("tables/respawn_points.cstbl", cs_pack_core::Role::Server)]),
        );
        let local = replay_release(&root, &start, &release).unwrap();
        let mut own = Own::enter(&local);
        let event = Event::ZoneChange {
            zone: Zone::Row(2),
            position,
            heading,
        };
        own.fire(&local, event).unwrap();
        let change = own.receives(&local, "the zone change", |message| match message {
            ServerMessage::ZoneChange(change) => Some((change.zone, change.position, change.heading)),
            _ => None,
        });
        local.shutdown().unwrap();
        change
    };
    let within =
        |[x, _, z]: [f32; 3], low: f32| (low..=low + 2.0).contains(&x) && (low..=low + 2.0).contains(&z);
    let (zone, at, heading) = lands("first", 1, None, None);
    assert!(
        zone == 2 && within(at, 40.0),
        "nation 1 lands at {at:?} in zone {zone}"
    );
    assert!((heading - 0.5).abs() < 1e-6, "{heading}");
    let (zone, at, _) = lands("second", 2, None, Some(90.0));
    assert!(
        zone == 2 && within(at, 60.0),
        "nation 2 lands at {at:?} in zone {zone}"
    );
    let (_, _, heading) = lands("turned", 1, None, Some(90.0));
    assert!((heading - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{heading}");
    let (zone, [x, _, z], _) = lands("placed", 2, Some([30.0, 0.0, 30.0]), None);
    assert_eq!((zone, x, z), (2, 30.0, 30.0));
}

/// Q-1731: a `war_open` without `war` opens the profile's war holding the next `zone_change` zone, else the profile's
/// only nation war.
#[test]
fn q1731_war_open_takes_the_next_zone_war_or_the_only_nation_war() {
    let temp = tempfile::tempdir().unwrap();
    // Q-1733: war 3 holds the start's zone, so the start names it.
    let local = replay_files(temp.path(), &war_start("war = 3\n"), (None, "per_level"), &WARS).unwrap();
    let content = local.content();
    let events = [
        timed(0.0, war_open(None)),
        timed(0.5, zone_change(2)),
        timed(1.0, war_open(None)),
        timed(1.0, war_open(Some(5))),
        timed(1.5, zone_change(1)),
        timed(2.0, war_open(None)),
    ];
    // The next zone's war, though it is not a nation war; then zone 1's (the nation war); then, with no zone_change
    // after it, the only nation war. A named war is kept.
    assert_eq!(
        war_opens(content, &events).unwrap(),
        BTreeMap::from([(0, 5), (2, 3), (5, 3)])
    );
    let unknown = [timed(0.0, war_open(Some(9)))];
    assert_eq!(
        war_opens(content, &unknown).err().unwrap().to_string(),
        "server_events entry 1: war_open names war 9, which the profile does not define"
    );
    local.shutdown().unwrap();
}

/// Q-1731: a profile with neither a war holding the next zone nor a single nation war refuses a `war_open` without
/// `war`, and so the capture.
#[test]
fn q1731_war_open_without_a_war_to_open_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let events = "[[session.start.server_events]]\nt = 0.5\nevent = 'war_open'\n";
    let error = replay(&temp.path().join("none"), &placement_start("", events))
        .err()
        .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(
        error.to_string(),
        "server_events entry 1 at t=0.5: war_open names no war, no zone_change follows it, and the profile has no \
         single nation war"
    );
    // Two nation wars, neither holding zone 2.
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 3\nname = 'war.one'\nzones = [1]\n[[war]]\nid = 4\nname = 'war.two'\nzones = [1]\n",
    )];
    let zone = "[[session.start.server_events]]\nt = 1\nevent = 'zone_change'\nzone = 2\n";
    let root = temp.path().join("two");
    // Q-1994: the zone change has its `arrive` step.
    let error = replay_release_steps(
        &root,
        &placement_start("", &format!("{events}{zone}")),
        &release(&root.join("content"), None, "per_level", &wars, &[]),
        "[[step]]\nt = 1.5\naction = 'arrive'\nwhat = 'zone'\n[[step]]\nt = 2\naction = 'mark'\nname = 'image'\n",
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "server_events entry 1 at t=0.5: war_open names no war, and the profile has neither a war holding zone 2 \
         (the next zone_change's) nor a single nation war"
    );
}

/// Profile war 5, the only war (a nation war), over zone 2: its timer is kind 1 in slot 3, shown in zones 1 and 2, its
/// `opened` notice has its own kind, and it has no `max_minutes`.
const OPENED_WAR: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.nation'\nzones = [2]\ntimer = { kind = 1, slot = 3, zones = [1, 2] }\n\
     notices = { opened = { text = 'war.test.opened', kind = 'war_line' } }\n",
)];

/// REF-020A (Q-2575, WAR-011): a `war_open` with `minutes = 120` runs the server's own opening of the war it chooses
/// (here the profile's only nation war): the character's client gets `WarState` open over the war's zones with 7,200 s
/// left, the war's `opened` notice in its kind and the war's timer with about 120 minutes left, and the server holds
/// the war open. The loader refuses `minutes` on another event.
#[test]
fn ref_020a_q2575_war_open_runs_the_server_opening_with_its_minutes() {
    let temp = tempfile::tempdir().unwrap();
    let events = "[[session.start.server_events]]\nt = 0.5\nevent = 'war_open'\nminutes = 120\n";
    let local = replay_files(
        &temp.path().join("open"),
        &format!("{}{events}", war_start("")),
        (None, "per_level"),
        &OPENED_WAR,
    )
    .unwrap();
    assert_eq!(local.war_opens, BTreeMap::from([(0, 5)]));
    assert_eq!(war_phase(&local, 5), "Closed");
    let mut own = Own::enter(&local);
    own.fire(
        &local,
        Event::WarOpen {
            war: None,
            minutes: Some(120),
        },
    )
    .unwrap();
    let state = own.receives(&local, "the war's WarState", |message| match message {
        ServerMessage::WarState(state) => Some(state.clone()),
        _ => None,
    });
    assert_eq!(
        (state.war, state.state, state.zones.as_slice(), state.seconds),
        (5, cs_proto::WarPhase::Open, &[2][..], Some(7200))
    );
    let notice = own.receives(&local, "the opened notice", |message| match message {
        ServerMessage::Notice(notice) if notice.text.as_deref() == Some("war.test.opened") => {
            Some(notice.clone())
        }
        _ => None,
    });
    assert_eq!((notice.kind.as_str(), notice.literal), ("war_line", None));
    let timer = own.receives(&local, "the war's timer", |message| match message {
        ServerMessage::Timer(timer) => Some(timer.clone()),
        _ => None,
    });
    assert_eq!((timer.slot, timer.kind, timer.value), (3, 1, None));
    assert!(
        timer
            .seconds
            .is_some_and(|seconds| (7140..=7200).contains(&seconds)),
        "{timer:?}"
    );
    assert_eq!(war_phase(&local, 5), "Open");
    local.shutdown().unwrap();
    // `minutes` belongs to `war_open` alone.
    let refused =
        "[[session.start.server_events]]\nt = 0.5\nevent = 'war_timer'\nseconds = 90\nminutes = 120\n";
    let error = replay_files(
        &temp.path().join("refused"),
        &format!("{}{refused}", war_start("")),
        (None, "per_level"),
        &OPENED_WAR,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("unknown field `minutes`"), "{error}");
}

/// A start in zone 1 with `root` (such as a `war`) at the start's root.
fn war_start(root: &str) -> String {
    format!("[session.start]\n{root}{CHARACTER}")
}

/// The phase of `war` in the embedded server's `war list` (its line is `<id> <name> <kind> <phase> ...`).
fn war_phase(local: &Embedded, war: u16) -> String {
    let list = local
        .runtime
        .block_on(
            local
                .server
                .operator_for_test(r#"{"command":"war list","world":1}"#),
        )
        .unwrap();
    list.lines()
        .find(|line| line.starts_with(&format!("{war} ")))
        .and_then(|line| line.split_whitespace().nth(3))
        .unwrap_or_else(|| panic!("no war {war} in {list}"))
        .to_owned()
}

/// Q-1733: a start's `war` is open in the server before anyone enters, so the server sends its state on entry; a
/// start without one leaves the profile's wars closed.
#[test]
fn q1733_start_war_opens_before_entry() {
    let temp = tempfile::tempdir().unwrap();
    // War 5 holds zone 2, not the start's zone 1; war 3 holds zone 1.
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n",
    )];
    let start = war_start("war = 5\n");
    let local = replay_files(&temp.path().join("open"), &start, (None, "per_level"), &wars).unwrap();
    assert_eq!(local.war, Some(5));
    assert_eq!(war_phase(&local, 5), "Open");
    local.shutdown().unwrap();
    let local = replay_files(
        &temp.path().join("closed"),
        &war_start(""),
        (None, "per_level"),
        &wars,
    )
    .unwrap();
    assert_eq!(local.war, None);
    assert_eq!(war_phase(&local, 5), "Closed");
    local.shutdown().unwrap();
}

/// Q-1733: a start in a zone only a war holds is refused without a `war`, and a `war` the profile does not define is
/// refused.
#[test]
fn q1733_start_in_a_war_zone_needs_a_defined_war() {
    let temp = tempfile::tempdir().unwrap();
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 3\nname = 'war.one'\nzones = [1]\n[[war]]\nid = 4\nname = 'war.two'\nzones = [2, 1]\n",
    )];
    let error = replay_files(
        &temp.path().join("none"),
        &war_start(""),
        (None, "per_level"),
        &wars,
    )
    .err()
    .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(
        error.to_string(),
        "session.start.character.zone 1 is held only by profile war 3, 4; the start needs a war"
    );
    let error = replay_files(
        &temp.path().join("unknown"),
        &war_start("war = 9\n"),
        (None, "per_level"),
        &wars,
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "session.start.war names war 9, which the profile does not define"
    );
    let local = replay_files(
        &temp.path().join("named"),
        &war_start("war = 4\n"),
        (None, "per_level"),
        &wars,
    )
    .unwrap();
    assert_eq!(war_phase(&local, 4), "Open");
    local.shutdown().unwrap();
}

/// Q-1738: a GM start (`gm = true`) at `GameMaster` or above in a zone only a war holds stands there without `war`, and
/// no war opens; below `GameMaster` the entry check sends it home, so it still needs a war.
#[test]
fn q1738_gm_start_in_a_war_zone_needs_no_war() {
    let temp = tempfile::tempdir().unwrap();
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 3\nname = 'war.one'\nzones = [1]\n",
    )];
    let local = replay_files(
        &temp.path().join("gm"),
        &war_start("").replace("heading = 0\n", "heading = 0\ngm = true\n"),
        (None, "per_level"),
        &wars,
    )
    .unwrap();
    assert_ne!(war_phase(&local, 3), "Open");
    local.shutdown().unwrap();
    // A profile GM level below `GameMaster` is sent home by the entry check, so that start still needs a war.
    let error = replay_files(
        &temp.path().join("helper"),
        &war_start("").replace("heading = 0\n", "heading = 0\ngm = true\n"),
        (Some("gm_level = 1\n"), "per_level"),
        &wars,
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "session.start.character.zone 1 is held only by profile war 3; the start needs a war"
    );
}

/// REF-033 (Q-1888, WAR-022): a start whose zone a profile war holds is sent home at login unless a war holding that
/// zone is the one open at entry (the start's `war`); a zone no war holds is never sent home.
#[test]
fn q1888_a_start_in_a_war_zone_with_no_war_open_is_sent_home() {
    let source = cs_profile::MemorySource::new()
        .with(
            cs_profile::MANIFEST_ID,
            "name='war-start'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war']",
        )
        .with(
            "profile/war.toml",
            "[[war]]\nid = 3\nname = 'war.one'\nzones = [2]\n\
             [[war]]\nid = 4\nname = 'war.two'\nkind = 'event'\nzones = [2, 5]\n\
             [[war]]\nid = 6\nname = 'war.three'\nzones = [7]\n",
        );
    let profile = cs_profile::Profile::load(
        &source,
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    )
    .unwrap();
    for (zone, open, sent_home) in [
        // No war open, or only one holding other zones.
        (2, None, true),
        (2, Some(6), true),
        (5, Some(3), true),
        (7, None, true),
        // A war holding the zone is open, whichever of its holders.
        (2, Some(3), false),
        (2, Some(4), false),
        (5, Some(4), false),
        (7, Some(6), false),
        // No war holds the zone.
        (1, None, false),
        (1, Some(3), false),
    ] {
        assert_eq!(
            released_home(&profile, zone, open),
            sent_home,
            "zone {zone}, open {open:?}"
        );
    }
}

/// Q-1733: a `warmap_flags` without `war` after a start `war` uses that war where it holds the replay zone, though
/// another war holds the zone too, and also in a zone no war holds.
#[test]
fn q1733_warmap_flags_use_the_start_war() {
    let temp = tempfile::tempdir().unwrap();
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 3\nname = 'war.one'\nzones = [1]\n[[war]]\nid = 4\nname = 'war.two'\nzones = [1]\n",
    )];
    let local = replay_files(temp.path(), &war_start("war = 4\n"), (None, "per_level"), &wars).unwrap();
    let profile = &local.content().profile;
    let flags = Event::WarmapFlags {
        war: None,
        owners: vec![1, 2],
    };
    for zone in [1, 2] {
        let ServerMessage::WarObjectives(objectives) =
            presentation(&flags, profile, zone, (None, Opened::default(), local.war)).unwrap()
        else {
            panic!("not war objectives")
        };
        assert_eq!(objectives.war, 4, "zone {zone}");
    }
    // Without a start war, the zone's first profile war; a named war is kept.
    let ServerMessage::WarObjectives(objectives) =
        presentation(&flags, profile, 1, (None, Opened::default(), None)).unwrap()
    else {
        panic!("not war objectives")
    };
    assert_eq!(objectives.war, 3);
    let named = Event::WarmapFlags {
        war: Some(3),
        owners: vec![],
    };
    let ServerMessage::WarObjectives(objectives) =
        presentation(&named, profile, 1, (None, Opened::default(), local.war)).unwrap()
    else {
        panic!("not war objectives")
    };
    assert_eq!(objectives.war, 3);
    local.shutdown().unwrap();
}

/// Nations 1 and 2 of a synthetic release; their names are in the default language's strings ([`nation_names`]).
const NATIONS: [(&str, &str); 1] = [(
    "tables/nations.toml",
    "[[row]]\nid = 1\nname = 'nation.hill'\n[[row]]\nid = 2\nname = 'nation.sea_harbor'\n",
)];

/// The English names of [`NATIONS`], as a compiled strings asset.
fn nation_names() -> (String, Vec<u8>) {
    let table = strings::parse_source(
        "en",
        "nation",
        b"\"nation.hill\" = 'Hill'\n\"nation.sea_harbor\" = 'Sea Harbor'\n",
    )
    .unwrap();
    (
        strings::asset_path("en", "nation").unwrap(),
        strings::write(&table).unwrap(),
    )
}

/// Starts `start`'s replay on a release with [`NATIONS`] and their names.
fn nation_replay(root: &Path, start: &str) -> Result<Embedded> {
    let (path, bytes) = nation_names();
    let release = release(
        &root.join("content"),
        None,
        "per_level",
        &NATIONS,
        &[(&path, &bytes)],
    );
    replay_release(root, start, &release)
}

/// Q-1733: `nation` is the nation's ID (an integer or a digit string) or its name, compared ignoring case, spaces and
/// punctuation, on the character and on a player placement; an unknown name is refused.
#[test]
fn q1733_nation_by_id_or_name() {
    let temp = tempfile::tempdir().unwrap();
    let seeded = |local: &Embedded, character: CharId| {
        local
            .runtime
            .block_on(local.server.storage().load_character(character).unwrap())
            .unwrap()
            .unwrap()
            .nation
    };
    for (index, (own, other)) in [
        ("'Sea Harbor'", "1"),
        ("'seaharbor'", "'Hill'"),
        ("' SEA-HARBOR '", "'hill.'"),
        ("'sea_harbor!'", "' 1 '"),
        ("2", "'H i l l'"),
        ("'2'", "'nation.hill'"),
    ]
    .into_iter()
    .enumerate()
    {
        let start = format!(
            "[session.start]\n{CHARACTER}nation = {own}\n\
             [[session.start.placements]]\nid = 'other'\nkind = 'player'\nname = 'Other'\nnation = {other}\n"
        );
        let local = nation_replay(&temp.path().join(index.to_string()), &start).unwrap();
        assert_eq!(seeded(&local, local.replay.unwrap().0), 2, "{own}");
        assert_eq!(seeded(&local, local.players["other"].character), 1, "{other}");
        local.shutdown().unwrap();
    }
    let unknown = format!("[session.start]\n{CHARACTER}nation = 'Sea Harbour'\n");
    let error = nation_replay(&temp.path().join("unknown"), &unknown)
        .err()
        .unwrap();
    assert!(error.is::<PrerequisiteMissing>(), "{error}");
    assert!(
        error.to_string().contains("profile nation \"Sea Harbour\""),
        "{error}"
    );
    let unknown = format!(
        "[session.start]\n{CHARACTER}nation = 2\n\
         [[session.start.placements]]\nid = 'other'\nkind = 'player'\nname = 'Other'\nnation = 'Hills'\n"
    );
    let error = nation_replay(&temp.path().join("placed"), &unknown)
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "player \"other\" has unknown nation \"Hills\"");
}

/// REF-020A: a setup with a placement reads the replay zone's world and terrain assets as package assets, so a terrain
/// larger than a profile file (1 MiB) still replays.
#[test]
fn ref_020a_setup_zone_larger_than_a_profile_file_loads() {
    const TERRAIN: &str = "terrain/synthetic.csterrain";
    const SIDE: u32 = 385;
    const HEIGHT: f32 = 1.5;
    let cells = (SIDE as usize - 1).pow(2);
    let floor = cs_formats::terrain::Terrain {
        header: cs_formats::terrain::Header {
            samples_per_side: SIDE,
            cell_size: 4.0,
            origin: [-32.0, 0.0],
            layer_blend: cs_formats::terrain::LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: vec![HEIGHT; (SIDE * SIDE) as usize],
        normals: None,
        cells: vec![
            cs_formats::terrain::Cell {
                tiles: [cs_formats::terrain::NO_TILE; 2],
                orientations: [0; 2],
                colour_map_cell: false,
            };
            cells
        ],
        tiles: None,
        colour_map: None,
        light_map: None,
        water: None,
    };
    let bytes = cs_formats::terrain::write(&floor).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let release = release(
        &temp.path().join("content"),
        None,
        "per_level",
        &[],
        &[(TERRAIN, &bytes)],
    );
    let packaged = Content::open(&release)
        .unwrap()
        .read(TERRAIN, usize::MAX)
        .unwrap();
    assert!(
        packaged.len() > cs_profile::MAX_FILE_BYTES,
        "the terrain must exceed a profile file"
    );
    let start = placement_start(
        "[[session.start.placements]]\nid = 'friend'\nkind = 'player'\nname = 'Friend'\nground = [6, 6]\n",
        "",
    );
    let local = replay_release(temp.path(), &start, &release).unwrap();
    assert!(local.players.contains_key("friend"));
    let terrain = local.zone_ground.as_ref().unwrap().terrain();
    assert_eq!(terrain.asset().header.samples_per_side, SIDE);
    assert_eq!(local.ground(6.0, 6.0).unwrap(), [6.0, HEIGHT, 6.0]);
    local.shutdown().unwrap();
}

/// Q-2236: the terrain height of [`raised_floor_terrain`].
const FLOOR_TERRAIN: f32 = 0.5;
/// Q-2236: the height of [`raised_floor_zone`]'s raised floor, over x and z from 0 to 16.
const RAISED_FLOOR: f32 = 3.0;

/// Q-2236: the synthetic zone's terrain, flat at [`FLOOR_TERRAIN`] over x from −32 to 96 and z from 0 to 128.
fn raised_floor_terrain() -> cs_formats::terrain::Terrain {
    raised_floor_terrain_at(FLOOR_TERRAIN)
}

/// As [`raised_floor_terrain`], flat at `height`.
fn raised_floor_terrain_at(height: f32) -> cs_formats::terrain::Terrain {
    cs_formats::terrain::Terrain {
        header: cs_formats::terrain::Header {
            samples_per_side: 33,
            cell_size: 4.0,
            origin: [-32.0, 0.0],
            layer_blend: cs_formats::terrain::LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: vec![height; 33 * 33],
        normals: None,
        cells: vec![
            cs_formats::terrain::Cell {
                tiles: [cs_formats::terrain::NO_TILE; 2],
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

/// Q-2236: a synthetic two-floor zone: its terrain ([`raised_floor_terrain`]) and, in its one 32 m grid cell, an
/// upward floor at [`RAISED_FLOOR`] over x and z from 0 to 16.
fn raised_floor_zone() -> cs_formats::zone::Zone {
    raised_floor_zone_at(RAISED_FLOOR)
}

/// As [`raised_floor_zone`], with its floor at `y`.
fn raised_floor_zone_at(y: f32) -> cs_formats::zone::Zone {
    use cs_formats::zone::{CellType, Face, Grid, GridLists, Header, Zone};
    let floor = |vertices: [[f32; 3]; 3]| Face {
        vertices,
        wall: false,
        arrival: false,
    };
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [vec![0u32, 1]]).unwrap();
    Zone {
        header: Header {
            grid_origin: [0.0, 0.0],
            sub_cell_size: 32.0,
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
        faces: vec![
            floor([[0.0, y, 0.0], [0.0, y, 16.0], [16.0, y, 0.0]]),
            floor([[16.0, y, 0.0], [0.0, y, 16.0], [16.0, y, 16.0]]),
        ],
        arrival: None,
        areas: Vec::new(),
        sound_sets: Vec::new(),
        sound_areas: Vec::new(),
        lights: Vec::new(),
        flags: Vec::new(),
        birds: Vec::new(),
    }
}

/// The synthetic two-floor zone's ground as the client's movement world holds it, its terrain flat at `terrain` and its
/// floor at `floor`, for the height INP-097 places the client at (Q-2239).
struct ClientGround {
    terrain: cs_world::terrain::Terrain,
    collision: cs_world::collision::ZoneCollision,
}

impl ClientGround {
    fn new(terrain: f32, floor: f32) -> Self {
        let profile = cs_profile::Profile::defaults(
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        );
        Self {
            terrain: cs_world::terrain::Terrain::new(
                raised_floor_terrain_at(terrain),
                cs_profile::engine::terrain::TerrainSettings::from_profile(&profile),
            )
            .unwrap(),
            collision: cs_world::assembly::map_collision(&raised_floor_zone_at(floor)),
        }
    }

    /// The height INP-097 places a client sent to `[x, y, z]` in outdoor zone 1 at; None off the terrain.
    fn placed(&self, [x, y, z]: [f32; 3]) -> Option<f32> {
        let profile = cs_profile::Profile::defaults(
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        );
        let settings = cs_world::movement::MovementSettings::from_profile(&profile);
        cs_world::movement::placement_height(self, &settings, 1, cs_world::movement::Vec2::new(x, z), y)
    }
}

impl cs_world::movement::MovementWorld for ClientGround {
    fn inside(&self, point: cs_world::movement::Vec2) -> bool {
        self.terrain.is_inside(point)
    }
    fn terrain_height(&self, point: cs_world::movement::Vec2) -> Option<f32> {
        self.terrain.height_at(point)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, point: cs_world::movement::Vec2, reference_y: f32) -> Option<cs_world::collision::Hit> {
        self.collision.nearest_surface(point, reference_y)
    }
    fn probe(
        &self,
        _: cs_world::movement::Vec3,
        _: cs_world::movement::Vec3,
        _: f32,
        _: Option<f32>,
    ) -> Option<cs_world::collision::Hit> {
        None
    }
}

/// Q-2239 (REF-020A, INP-097): the client places itself once at a start in the synthetic two-floor zone. With `y` = 0
/// a floor above the terrain loses to the terrain, also one less than a metre up (placed again from the terrain, it
/// would be taken); a floor below the terrain, nearer to 0, wins. A start on the floor stands on it; off the terrain
/// the start keeps its height.
#[test]
fn q2239_a_start_stands_where_the_client_places_itself() {
    let high = ClientGround::new(FLOOR_TERRAIN, RAISED_FLOOR);
    assert_eq!(high.placed([5.0, 0.0, 5.0]), Some(FLOOR_TERRAIN));
    assert_eq!(high.placed([5.0, RAISED_FLOOR, 5.0]), Some(RAISED_FLOOR));
    let low_floor = FLOOR_TERRAIN + 0.75;
    let low = ClientGround::new(FLOOR_TERRAIN, low_floor);
    assert_eq!(low.placed([5.0, 0.0, 5.0]), Some(FLOOR_TERRAIN));
    assert_eq!(low.placed([5.0, FLOOR_TERRAIN, 5.0]), Some(low_floor));
    let below = ClientGround::new(FLOOR_TERRAIN + 12.0, FLOOR_TERRAIN + 10.5);
    assert_eq!(below.placed([5.0, 0.0, 5.0]), Some(FLOOR_TERRAIN + 10.5));
    assert_eq!(low.placed([500.0, 7.0, 500.0]), None);
}

/// Q-2236 (REF-020A, ZON-044): a `ground`, `ahead` or `within` placement stands at the ground height with the start
/// character's height as the reference height: on the raised floor when the character stands on it, on the terrain
/// beneath when the character stands there, and on the terrain wherever no surface lies; off the terrain, nowhere.
#[test]
fn q2236_placements_stand_on_the_floor_the_character_stands_on() {
    let profile = cs_profile::Profile::defaults(
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    );
    let terrain = cs_world::terrain::Terrain::new(
        raised_floor_terrain(),
        cs_profile::engine::terrain::TerrainSettings::from_profile(&profile),
    )
    .unwrap();
    let ground = ZoneGround::new(terrain, &raised_floor_zone(), &profile).unwrap();
    let placed = |placement: Placement, origin: [f32; 3]| placement.position(&ground, origin, 0.0);
    let at = |point: [f32; 2]| Placement {
        ground: Some(point),
        ..Default::default()
    };
    let ahead = |distance: f32| Placement {
        ahead: Some(distance),
        ..Default::default()
    };
    let within = |radius: f32| Placement {
        within: Some(radius),
        ..Default::default()
    };
    // Heading 0 is +z: `ahead = 4` stands at [8, 12], `within = 4` first tries [8, 10]; all three on the floor.
    for (reference, height) in [(RAISED_FLOOR, RAISED_FLOOR), (FLOOR_TERRAIN, FLOOR_TERRAIN)] {
        let origin = [8.0, reference, 8.0];
        assert_eq!(
            placed(at([12.0, 4.0]), origin),
            Some([12.0, height, 4.0]),
            "{reference}"
        );
        assert_eq!(
            placed(ahead(4.0), origin),
            Some([8.0, height, 12.0]),
            "{reference}"
        );
        assert_eq!(
            placed(within(4.0), origin),
            Some([8.0, height, 10.0]),
            "{reference}"
        );
    }
    // Off any surface: the terrain height, whatever the character's height.
    let origin = [8.0, RAISED_FLOOR, 8.0];
    assert_eq!(
        placed(at([40.0, 40.0]), origin),
        Some([40.0, FLOOR_TERRAIN, 40.0])
    );
    assert_eq!(placed(ahead(20.0), origin), Some([8.0, FLOOR_TERRAIN, 28.0]));
    // Off the terrain: nowhere.
    assert_eq!(placed(at([500.0, 4.0]), origin), None);
}

/// Q-2236 (REF-020A): the replay reads the zone's floors with its terrain, so on a two-floor zone a placed player and
/// a placed NPC stand on the raised floor the start character stands on.
#[test]
fn q2236_replay_places_on_the_raised_floor_of_the_zone() {
    let temp = tempfile::tempdir().unwrap();
    let zone = raised_floor_zone().to_bytes().unwrap();
    let terrain = cs_formats::terrain::write(&raised_floor_terrain()).unwrap();
    let release = release(
        &temp.path().join("content"),
        None,
        "per_level",
        &ZONE_SPAWN,
        &[
            ("zones/synthetic.cszone", &zone),
            ("terrain/synthetic.csterrain", &terrain),
        ],
    );
    let start = format!(
        "[session.start]\n{}\n[[session.start.placements]]\nid = 'friend'\nkind = 'player'\nname = 'Friend'\n\
         ground = [12, 4]\n",
        CHARACTER.replace(
            "position = [5, 0, 5]",
            &format!("position = [8, {RAISED_FLOOR}, 8]")
        )
    );
    let local = replay_release(temp.path(), &start, &release).unwrap();
    let stored = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .load_character(local.players["friend"].character)
                .unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(stored.state.position, [12.0, RAISED_FLOOR, 4.0]);
    let keeper = Placement {
        ground: Some([12.0, 4.0]),
        ..keeper_placement()
    };
    for (reference, height) in [(RAISED_FLOOR, RAISED_FLOOR), (FLOOR_TERRAIN, FLOOR_TERRAIN)] {
        let placed = local.spawn(&keeper, [8.0, reference, 8.0], 0.0).unwrap();
        assert_eq!(placed.position, [12.0, height, 4.0], "{reference}");
    }
    local.shutdown().unwrap();
}

/// REF-020A, INP-097 (Q-2239): a start at `y = 0` over ground higher than 0 (the terrain 12 m up, at 12.5, with a
/// floor 1.5 m below it, both under the start) is stored and entered at its position as given, so the server holds the
/// character at 0. The client places itself once, on the floor below the terrain, the surface nearer to 0, and the
/// setup puts the server's character there with the stop report the client's first move report would be, before any
/// placement: the server takes it without a correction. An `ahead` NPC placed from the client's height (on the terrain,
/// as Q-2236 places it) is then within the server's 3D reach (`npc.window_range`), so `Interact` gets its reply; from
/// the given height it is not.
#[test]
fn q2239_a_start_at_y_0_on_raised_ground_reaches_a_placed_npc_from_the_client_s_height() {
    const LIFT: f32 = 12.0;
    let terrain_height = FLOOR_TERRAIN + LIFT;
    let floor = terrain_height - 1.5;
    let temp = tempfile::tempdir().unwrap();
    let zone = raised_floor_zone_at(floor).to_bytes().unwrap();
    let terrain = cs_formats::terrain::write(&raised_floor_terrain_at(terrain_height)).unwrap();
    let release = release(
        &temp.path().join("content"),
        None,
        "per_level",
        &ZONE_SPAWN,
        &[
            ("zones/synthetic.cszone", &zone),
            ("terrain/synthetic.csterrain", &terrain),
        ],
    );
    // CHARACTER starts at [5, 0, 5], over the floor, facing +z.
    let start = format!(
        "[session.start]\n{CHARACTER}\n[[session.start.placements]]\nid = 'keeper'\nkind = 'npc'\ntemplate = 1\n\
         ahead = 2\n"
    );
    let local = replay_release(temp.path(), &start, &release).unwrap();
    let (character, _) = local.replay.unwrap();
    let stored = local
        .runtime
        .block_on(local.server.storage().load_character(character).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(stored.state.position, [5.0, 0.0, 5.0], "the stored start");
    let (bot, enter, _) = local.runtime.block_on(login_own(&local));
    assert_eq!(enter.position, [5.0, 0.0, 5.0], "the server's character on entry");
    let mut own = Own {
        bot,
        entity: enter.entity,
    };
    // The client half: INP-097 places the client on the floor below the terrain.
    let placed = ClientGround::new(terrain_height, floor)
        .placed(enter.position)
        .unwrap();
    assert_eq!(placed, floor, "the height the client takes");
    let shown = [5.0, placed, 5.0];
    let keeper = Placement {
        ahead: Some(2.0),
        ..keeper_placement()
    };
    let npc = local.spawn(&keeper, shown, 0.0).unwrap();
    assert_eq!(npc.position, [5.0, terrain_height, 7.0]);
    let reply = |message: &ServerMessage| match message {
        ServerMessage::NpcMenu(menu) if menu.npc == npc.id => Some("menu"),
        ServerMessage::EntityAction(action) if action.id == npc.id => Some("talk"),
        ServerMessage::MoveCorrection(_) => Some("correction"),
        _ => None,
    };
    // What the server answers until it is quiet for half a second.
    let answers = |own: &mut Own| {
        local.runtime.block_on(async {
            let mut seen = Vec::new();
            while let Ok(message) = tokio::time::timeout(Duration::from_millis(500), own.bot.recv()).await {
                seen.extend(reply(&message.unwrap()));
            }
            seen
        })
    };
    // From the given height the NPC is out of reach: the server answers nothing.
    own.send(cs_proto::ClientMessage::Interact(cs_proto::Interact {
        target: npc.id,
    }));
    assert_eq!(answers(&mut own), Vec::<&str>::new(), "from the given height");
    // The setup's stop report at the client's height, as the client's controls send it (their first, seq 0).
    own.send(cs_proto::ClientMessage::MoveInput(cs_proto::MoveInput {
        seq: 0,
        tick: enter.tick,
        position: shown,
        heading: enter.heading,
        mode: cs_proto::MoveMode::Stop,
        speed: Some(0.0),
    }));
    assert_eq!(answers(&mut own), Vec::<&str>::new(), "the stop report");
    own.send(cs_proto::ClientMessage::Interact(cs_proto::Interact {
        target: npc.id,
    }));
    assert_eq!(own.receives(&local, "the NPC's reply to Interact", reply), "talk");
    local.shutdown().unwrap();
}

/// Q-2245 (REF-020A): a start at `[5, y, 5]` in the synthetic two-floor zone, its terrain flat at `terrain` and its floor
/// at `floor` (over x and z from 0 to 16), with a player placement `friend` at `ground = [12, 4]`, on the floor's area.
/// Returns the height the client places itself at (INP-097 once from `y`), the placed player's stored position, and
/// where an NPC placement at `ground = [12, 6]` stands when spawned from the client's height, as the setup spawns it.
fn q2245_start_placements(terrain: f32, floor: f32, y: f32) -> (f32, [f32; 3], [f32; 3]) {
    let temp = tempfile::tempdir().unwrap();
    let zone = raised_floor_zone_at(floor).to_bytes().unwrap();
    let terrain_bytes = cs_formats::terrain::write(&raised_floor_terrain_at(terrain)).unwrap();
    let release = release(
        &temp.path().join("content"),
        None,
        "per_level",
        &ZONE_SPAWN,
        &[
            ("zones/synthetic.cszone", &zone),
            ("terrain/synthetic.csterrain", &terrain_bytes),
        ],
    );
    let start = format!(
        "[session.start]\n{}\n[[session.start.placements]]\nid = 'friend'\nkind = 'player'\nname = 'Friend'\n\
         ground = [12, 4]\n",
        CHARACTER.replace("position = [5, 0, 5]", &format!("position = [5, {y}, 5]"))
    );
    let local = replay_release(temp.path(), &start, &release).unwrap();
    let client = ClientGround::new(terrain, floor).placed([5.0, y, 5.0]).unwrap();
    let ground = local.zone_ground.as_ref().unwrap();
    assert_eq!(
        ground.start_height(1, [5.0, y, 5.0]),
        [5.0, client, 5.0],
        "INP-097 for the start"
    );
    let player = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .load_character(local.players["friend"].character)
                .unwrap(),
        )
        .unwrap()
        .unwrap()
        .state
        .position;
    let keeper = Placement {
        ground: Some([12.0, 6.0]),
        ..keeper_placement()
    };
    let npc = local.spawn(&keeper, [5.0, client, 5.0], 0.0).unwrap().position;
    local.shutdown().unwrap();
    (client, player, npc)
}

/// Q-2245 (REF-020A, INP-097, ZON-044): a start at `y = 0` over a floor less than a metre above the terrain (terrain
/// 0.5, floor 1.25). INP-097 gives the terrain from 0 (the floor is neither nearer to 0 nor below 1), so the client
/// stands on the terrain, and the terrain is the reference height of the placements, players as NPCs. ZON-044 from
/// that reference takes the floor 0.75 m up (within `collision.step_up`, 1 m, and above the terrain), so the placed
/// player and the placed NPC both stand on it, at the same height.
#[test]
fn q2245_a_start_at_y_0_over_a_low_floor_places_from_the_terrain() {
    let floor = FLOOR_TERRAIN + 0.75;
    let (client, player, npc) = q2245_start_placements(FLOOR_TERRAIN, floor, 0.0);
    assert_eq!(client, FLOOR_TERRAIN, "the client stands on the terrain");
    assert_eq!(player, [12.0, floor, 4.0], "the placed player");
    assert_eq!(npc, [12.0, floor, 6.0], "the placed NPC");
}

/// Q-2245 (REF-020A, INP-097): a start on the raised floor (terrain 0.5, floor 3) stands there, and so do its
/// placements: given at the floor, and given 1.1 m below it (1.9), where INP-097 takes the floor (1.1 m from the given
/// height, the terrain 1.4 m) while the given height as the reference would not reach it (more than
/// `collision.step_up` below) and would put the placed player on the terrain.
#[test]
fn q2245_a_start_on_a_raised_floor_places_players_on_the_floor() {
    for y in [RAISED_FLOOR, RAISED_FLOOR - 1.1] {
        let (client, player, npc) = q2245_start_placements(FLOOR_TERRAIN, RAISED_FLOOR, y);
        assert_eq!(client, RAISED_FLOOR, "the client stands on the floor from {y}");
        assert_eq!(player, [12.0, RAISED_FLOOR, 4.0], "the placed player from {y}");
        assert_eq!(npc, [12.0, RAISED_FLOOR, 6.0], "the placed NPC from {y}");
    }
}

/// Q-2245 (REF-020A, INP-097, ZON-044): a start at `y = 0` over a floor below the terrain (terrain 12.5, floor 11).
/// INP-097 gives the floor below, the surface nearer to 0, so the client stands there; the placements' reference is
/// that floor, but none stands below the terrain: the placed player and the placed NPC stand on the terrain.
#[test]
fn q2245_a_start_over_a_floor_below_the_terrain_places_on_the_terrain() {
    let terrain = FLOOR_TERRAIN + 12.0;
    let floor = terrain - 1.5;
    let (client, player, npc) = q2245_start_placements(terrain, floor, 0.0);
    assert_eq!(client, floor, "the client stands on the floor below the terrain");
    assert_eq!(player, [12.0, terrain, 4.0], "the placed player");
    assert_eq!(npc, [12.0, terrain, 6.0], "the placed NPC");
}

/// The synthetic items with a durability maximum on the blade (slot 0) and none on the cloak (slot 1).
const DURABILITY_ITEMS: &str = "[[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\n\
slots = [0]\ndurability_max = 50\n\
[[row]]\nid = 2001\nname = 'item.simple_cloak'\ncategory = 'armour'\nmodel = 2\nslots = [1]\n\
[[row]]\nid = 2002\nname = 'item.cloth_mantle'\ncategory = 'armour'\nmodel = 3\nslots = [2]\n";

/// Q-1734 (REF-020A): a `durability` event whose `max` differs from the equipped item's release maximum (as when the
/// release lacks the setup's item variant) is not refused: the replay uses the release maximum and the capture notes
/// the difference. A slot the release lacks, an empty slot and an item with no durability maximum are still refused.
#[test]
fn q1734_durability_max_other_than_the_release_is_noted() {
    use crate::front::messages::EquippedItem;
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &session_start("", "grade = 3\n"),
        (None, "per_level"),
        &[("tables/items.toml", DURABILITY_ITEMS)],
    )
    .unwrap();
    let equipment = [
        EquippedItem { slot: 0, item: 1001 },
        EquippedItem { slot: 1, item: 2001 },
    ];
    let check = |slot: Slot, max| {
        local
            .verify_durability(&equipment, &slot, max)
            .map_err(|error| error.to_string())
    };
    assert_eq!(
        check(Slot::Name("right_hand".into()), 70),
        Ok(Some(
            "durability.max 70 differs from the release maximum 50 for item 1001; the replay uses the release \
             maximum (Q-1734)"
                .into()
        ))
    );
    assert_eq!(check(Slot::Index(0), 50), Ok(None));
    assert_eq!(
        check(Slot::Name("back".into()), 50),
        Err("durability names item 2001 with no durability maximum".into())
    );
    assert_eq!(
        check(Slot::Name("mantle".into()), 50),
        Err("durability requires an equipped item in slot 2".into())
    );
    assert_eq!(
        check(Slot::Index(9), 50),
        Err("durability names a slot absent from the release".into())
    );
    local.shutdown().unwrap();
}

/// Synthetic items for ISV-012 (Q-2024): a blade whose `server_durability` (70) exceeds its `durability_max` (50) and
/// a token whose `server_durability` is null.
const SERVER_DURABILITY_ITEMS: &str = "[[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\n\
model = 1\nslots = [0]\ndurability_max = 50\nserver_durability = 70\n\
[[row]]\nid = 1002\nname = 'item.token'\ndurability_max = 40\n";

/// Starts a replay whose character holds `inventory` (a TOML array) and `equipment` on [`SERVER_DURABILITY_ITEMS`].
fn server_durability_replay(root: &Path, inventory: &str, equipment: &str) -> Result<Embedded> {
    let start = format!("[session.start]\ninventory = {inventory}\n{CHARACTER}equipment = {equipment}\n");
    replay_files(
        root,
        &start,
        (None, "per_level"),
        &[("tables/items.toml", SERVER_DURABILITY_ITEMS)],
    )
}

/// The durability of the item the replay character of `local` holds in `area` at `index`.
fn seeded_durability(local: &Embedded, area: u8, index: u16) -> Option<u32> {
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    character
        .state
        .inventory
        .iter()
        .find(|held| held.place.area == area && held.place.index == index)
        .map(|held| held.item.durability)
}

/// ISV-012 (Q-2024): a start bag item and an equipped item with no durability stated start at the item's
/// `server_durability` (70), above its `durability_max` (50), as the server makes a new instance.
#[test]
fn ref_q2024_unstated_seed_takes_server_durability_above_the_maximum() {
    let temp = tempfile::tempdir().unwrap();
    let local = server_durability_replay(
        temp.path(),
        "[{ slot = 2, item = 1001, count = 1 }]",
        "[{ slot = 0, item = 1001 }]",
    )
    .unwrap();
    assert_eq!(
        (seeded_durability(&local, 1, 2), seeded_durability(&local, 0, 0)),
        (Some(70), Some(70))
    );
    local.shutdown().unwrap();
}

/// ISV-012 (Q-2024): a start bag item with no durability stated whose `server_durability` is null starts at its
/// `durability_max`.
#[test]
fn ref_q2024_unstated_seed_with_null_server_durability_takes_the_maximum() {
    let temp = tempfile::tempdir().unwrap();
    let local =
        server_durability_replay(temp.path(), "[{ slot = 3, item = 1002, count = 1 }]", "[]").unwrap();
    assert_eq!(seeded_durability(&local, 1, 3), Some(40));
    local.shutdown().unwrap();
}

/// ISV-012 (Q-2024): a stated start durability between the item's `durability_max` (50) and its
/// `server_durability` (70) is within the instance range and is seeded as stated.
#[test]
fn ref_q2024_stated_seed_between_the_maximum_and_server_durability_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let local = server_durability_replay(
        temp.path(),
        "[{ slot = 4, item = 1001, count = 1, durability = 60 }]",
        "[]",
    )
    .unwrap();
    assert_eq!(seeded_durability(&local, 1, 4), Some(60));
    local.shutdown().unwrap();
}

/// ISV-012 (Q-2024): a stated start durability above both the item's `durability_max` and its `server_durability` is
/// outside the instance range and refused.
#[test]
fn ref_q2024_stated_seed_above_both_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let error = server_durability_replay(
        temp.path(),
        "[{ slot = 4, item = 1001, count = 1, durability = 71 }]",
        "[]",
    )
    .err()
    .unwrap();
    assert_eq!(error.to_string(), "item 1001 exceeds its maximum durability");
}

/// Logs the capture's own character in as the replay client does: the connection, its entry and what it received
/// while entering.
pub(super) async fn login_own(local: &Embedded) -> (cs_bot::Bot, cs_proto::EnterWorld, cs_bot::ZoneEntry) {
    let endpoint = &local.endpoint;
    let pin = STANDARD.encode(endpoint.pin.unwrap());
    let tls = cs_bot::BotTls::pinned(&[&pin]).unwrap();
    let realm = endpoint.realm.as_deref().unwrap();
    let secret = endpoint.password.as_deref().unwrap();
    let login_addr = local.server.login_addr().unwrap();
    let world_addr = local.server.world_addr(local.world).unwrap();
    let (character, _) = local.replay.unwrap();
    let hello = |role| cs_bot::Bot::hello_request("capture", cs_proto::Platform::Other, realm, role);
    let mut login = cs_bot::Bot::connect(login_addr, "127.0.0.1", tls.clone())
        .await
        .unwrap();
    login.hello(hello(cs_proto::Role::Login)).await.unwrap().unwrap();
    login.login(&local.account_name, secret).await.unwrap().unwrap();
    let ticket = login.select_server(local.world).await.unwrap();
    let mut bot = cs_bot::Bot::connect(world_addr, "127.0.0.1", tls).await.unwrap();
    bot.hello(hello(cs_proto::Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let enter = bot.select_character(character.0).await.unwrap();
    let entry = bot.zone_ready(enter.zone).await.unwrap();
    (bot, enter, entry)
}

/// Logs the capture's own character in as the replay client does: what it received while entering, and every message
/// the server sends in the second after entry.
fn enter_own(local: &Embedded) -> (cs_bot::ZoneEntry, Vec<ServerMessage>) {
    local.runtime.block_on(async {
        let (mut bot, _, entry) = login_own(local).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut after = Vec::new();
        while let Ok(message) = tokio::time::timeout_at(deadline, bot.recv()).await {
            after.push(message.unwrap());
        }
        (entry, after)
    })
}

/// The login quest snapshot of [`enter_own`], and every quest update the server sends in the second after entry.
fn enter_own_character(local: &Embedded) -> (Vec<cs_proto::QuestRecord>, Vec<cs_proto::QuestUpdate>) {
    let (entry, after) = enter_own(local);
    let updates = after
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::QuestUpdate(update) => Some(update),
            _ => None,
        })
        .collect();
    let records = entry
        .quest_lists
        .into_iter()
        .flat_map(|list| list.records)
        .collect();
    (records, updates)
}

/// Q-1734 (REF-020A): a quest the start lists keeps that state. With `first_session` left out, Q-1726's seeding
/// marks done only the first-login quests the start does not list, so a listed `active` first-login quest is stored
/// active; and the server does not start or complete it when the character enters (NQS-051's automatic offer is
/// for a character without the quest's record).
#[test]
fn q1734_listed_first_login_quest_keeps_its_state() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start(
        &format!("quests = [{{ id = {INTRO}, state = 1 }}]\n"),
        "grade = 3\n",
    );
    let local = replay(temp.path(), &start).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        character
            .state
            .events
            .quests
            .get(&INTRO)
            .map(|record| (record.status, record.completions)),
        Some((cs_storage::QuestStatus::Active, 0))
    );
    let (records, updates) = enter_own_character(&local);
    assert_eq!(
        records
            .iter()
            .filter(|record| record.quest == INTRO)
            .map(|record| record.status)
            .collect::<Vec<_>>(),
        [cs_proto::QuestStatus::Active]
    );
    assert!(
        updates.iter().all(|update| update.record.quest != INTRO),
        "{updates:?}"
    );
    local.shutdown().unwrap();
}

/// Q-1800 (REF-020A): a quest listed with `state = "none"` has no record: the start stores none, Q-1726's seeding does
/// not mark the first-login quest done, and a state name the start does not know is still refused. Q-1801: the
/// replay's login counts it as already offered, so the entry does not start it (NQS-051) and it still has no record.
#[test]
fn q1800_a_quest_listed_as_none_has_no_record() {
    let temp = tempfile::tempdir().unwrap();
    let start = session_start(
        &format!("quests = [{{ id = {INTRO}, state = \"none\" }}]\n"),
        "grade = 3\n",
    );
    let local = replay(temp.path(), &start).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    assert!(
        !character.state.events.quests.contains_key(&INTRO),
        "{:?}",
        character
            .state
            .events
            .quests
            .get(&INTRO)
            .map(|record| record.status)
    );
    let (records, updates) = enter_own_character(&local);
    assert!(records.iter().all(|record| record.quest != INTRO), "{records:?}");
    assert!(
        updates.iter().all(|update| update.record.quest != INTRO),
        "{updates:?}"
    );
    local.shutdown().unwrap();
    let start = session_start(
        &format!("quests = [{{ id = {INTRO}, state = \"gone\" }}]\n"),
        "grade = 3\n",
    );
    let error = replay(temp.path(), &start)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        error.contains("not available, active, ready, done or none"),
        "{error}"
    );
}

/// Q-1934 (REF): after the start's quests and bag are seeded, the replay runs the server's quest readiness once, as an
/// inventory change would: a quest at state 1 whose `auto_ready` step needs the 5 items the seeded bag holds starts
/// `ready`, while one whose step is not `auto_ready` (its needs also met) stays `active`.
#[test]
fn q1934_seeded_auto_ready_quest_with_its_needs_in_the_bag_starts_ready() {
    const READY: u32 = 92;
    const MANUAL: u32 = 93;
    let temp = tempfile::tempdir().unwrap();
    let start = format!(
        "[session.start]\n{CHARACTER}inventory = [{{ slot = 0, item = 501, count = 5 }}]\n\
         quests = [{{ id = {READY}, state = 1 }}, {{ id = {MANUAL}, state = 1 }}]\n"
    );
    let quests = format!(
        "[[row]]\nid = {INTRO}\ntitle = 'test.quest'\nauto_offer = 'start'\n\
         [[row]]\nid = {READY}\ntitle = 'test.quest'\n[[row]]\nid = {MANUAL}\ntitle = 'test.quest'\n"
    );
    let steps = format!(
        "[[row]]\nquest = {INTRO}\nstep = 1\nvariant = 0\n\
         [[row]]\nquest = {READY}\nstep = 1\nvariant = 0\nneeds = [{{ kind = 'item', item = 501, count = 5 }}]\n\
         [[row]]\nquest = {MANUAL}\nstep = 1\nvariant = 0\nauto_ready = false\n\
         needs = [{{ kind = 'item', item = 501, count = 5 }}]\n"
    );
    let files = [
        (
            "tables/items.toml",
            "[[row]]\nid = 501\nname = 'item.token'\nstack_max = 10\n\
             [[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\nslots = [0]\n",
        ),
        ("tables/quests.toml", quests.as_str()),
        ("tables/quest_steps.toml", steps.as_str()),
    ];
    let local = replay_files(temp.path(), &start, (None, "per_level"), &files).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    let status = |quest| {
        character
            .state
            .events
            .quests
            .get(&quest)
            .map(|record| record.status)
    };
    assert_eq!(
        (status(READY), status(MANUAL)),
        (
            Some(cs_storage::QuestStatus::Ready),
            Some(cs_storage::QuestStatus::Active)
        )
    );
    local.shutdown().unwrap();
}

/// Q-1802 (REF-020A): the replay's server runs with the fixed `world.simulation_seed`, which the run's notes name, so
/// its rolls (zone weather among them) repeat; the smoke server keeps the default drawn seed.
#[test]
fn q1802_replay_server_runs_with_a_fixed_simulation_seed() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &session_start("", "grade = 3\n")).unwrap();
    let seeds: Vec<_> = local
        .server
        .config()
        .worlds
        .iter()
        .map(|world| world.simulation_seed)
        .collect();
    assert_eq!(seeds, [Some(REPLAY_SIMULATION_SEED)]);
    assert!(
        local.notes.contains(&format!(
            "embedded server world.simulation_seed = {REPLAY_SIMULATION_SEED} (Q-1802)"
        )),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
    let smoke = replay_config(1, false).unwrap();
    assert!(smoke.worlds.iter().all(|world| world.simulation_seed.is_none()));
}

/// #255 (REF-030, Q-2023): the replay's server runs its rule scripts with the largest wall-clock limit, so no damage
/// roll or monster decision falls back to its default rule because the machine was busy; the smoke server keeps the
/// default limit, as a default server does.
#[test]
fn ref_030_replay_server_rules_do_not_depend_on_wall_time() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &session_start("", "grade = 3\n")).unwrap();
    assert_eq!(
        local.server.config().content.script.time_limit_ms,
        cs_script::MAX_TIME_LIMIT_MS
    );
    assert_eq!(REPLAY_SCRIPT_TIME_LIMIT_MS, cs_script::MAX_TIME_LIMIT_MS);
    local.shutdown().unwrap();
    let smoke = replay_config(1, false).unwrap();
    assert_eq!(
        smoke.content.script.time_limit_ms,
        cs_script::ScriptConfig::default().time_limit_ms
    );
    assert!(smoke.content.script.time_limit_ms < cs_script::MAX_TIME_LIMIT_MS);
}

/// Writes a synthetic `width` × `height` RGBA PNG under the reference repository `root` at `path`, giving its pixels.
fn symbol_png(root: &Path, path: &str, width: u32, height: u32) -> Vec<u8> {
    let rgba: Vec<u8> = (0..width * height)
        .flat_map(|index| [(index % 251) as u8, (index / 7) as u8, 0x5a, 0xff])
        .collect();
    cs_engine::capture::images::write_png(
        &root.join(path),
        &cs_render::RgbaImage {
            rgba: rgba.clone(),
            width,
            height,
        },
    )
    .unwrap();
    rgba
}

/// Q-1806 (REF-020A): `[clan]` `symbol` names a PNG in the reference repository; the replay registers it as the clan's
/// approved symbol, version 1, of `clans.symbol.size` (the synthetic release's default 32 × 32), before entry. The
/// chief's clan record is written whole, with or without other members. A symbol of another size, or a path outside
/// the reference repository, is refused.
#[test]
fn q1806_clan_symbol_is_the_approved_symbol_version_one() {
    let temp = tempfile::tempdir().unwrap();
    for (case, placements) in [("member", true), ("chief only", false)] {
        let root = temp.path().join(case);
        let pixels = symbol_png(&root, "windows/fixtures/clan-symbol.png", 32, 32);
        let mut start = session_start("", "grade = 3\nsymbol = 'windows/fixtures/clan-symbol.png'\n");
        if !placements {
            start.truncate(start.find("[[session.start.placements]]").unwrap());
        }
        let local = replay(&root, &start).unwrap();
        let [stored] = stored_clans(&local).try_into().unwrap();
        assert_eq!(
            (stored.symbol.version, stored.symbol.width, stored.symbol.height),
            (1, 32, 32),
            "{case}"
        );
        assert_eq!(stored.symbol.pixels, pixels, "{case}");
        local.shutdown().unwrap();
    }

    let root = temp.path().join("small");
    symbol_png(&root, "windows/fixtures/small.png", 8, 8);
    let error = replay(
        &root,
        &session_start("", "symbol = 'windows/fixtures/small.png'\n"),
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "clan.symbol \"windows/fixtures/small.png\": clan symbol is 8 × 8; clans.symbol.size is 32 × 32"
    );

    let root = temp.path().join("outside");
    symbol_png(temp.path(), "outside.png", 32, 32);
    fs::create_dir_all(&root).unwrap();
    let error = replay(&root, &session_start("", "symbol = '../outside.png'\n"))
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "clan.symbol \"../outside.png\" must be a file inside the reference repository"
    );
    let error = replay(
        &temp.path().join("absolute"),
        &session_start("", "symbol = '/outside.png'\n"),
    )
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("must be a path relative to the reference repository's root"),
        "{error}"
    );
}

/// Q-2157 (REF-030): `[[session.start.symbol_files]]` writes each `from` fixture of the reference repository as its
/// `file` in the client's `<settings>/<realm>/symbols/` (PLAT-030, here in portable mode under the replay's own files),
/// in the format the extension names, before the client starts; the client then reads it as a registration source
/// (CSC-083). A start without the table gets no client folders; a fixture that is missing or outside the reference
/// repository is a setup error naming the entry.
#[test]
fn q2157_symbol_files_are_written_to_the_sessions_symbols_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("staged");
    let pixels = symbol_png(&root, "windows/fixtures/clan-symbol.png", 32, 32);
    let files = "[[session.start.symbol_files]]\nfile = 'symbol.bmp'\nfrom = 'windows/fixtures/clan-symbol.png'\n\
                 [[session.start.symbol_files]]\nfile = 'symbol.png'\nfrom = 'windows/fixtures/clan-symbol.png'\n\
                 [[session.start.symbol_files]]\nfile = 'symbol.tga'\nfrom = 'windows/fixtures/clan-symbol.png'\n";
    let local = replay(&root, &format!("{}{files}", session_start("", ""))).unwrap();
    let realm = local.endpoint.realm.clone().unwrap();
    let folders = local
        .client_folders
        .as_ref()
        .expect("the start's symbol files have client folders");
    assert!(
        folders.settings().ends_with(Path::new("settings").join(&realm)),
        "{:?}",
        folders.settings()
    );
    assert!(
        folders.cache().ends_with(Path::new("cache").join(&realm)),
        "{:?}",
        folders.cache()
    );
    let symbols = folders.settings().join("symbols");
    let mut names: Vec<_> = fs::read_dir(&symbols)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["symbol.bmp", "symbol.png", "symbol.tga"]);
    for name in names {
        let read =
            crate::front::clan_runtime::symbols::SourcePixels::read(&symbols.join(&name), None, [32, 32])
                .unwrap_or_else(|| panic!("the client refuses {name}"));
        assert!(read.rgba == pixels, "{name}: pixels differ");
    }
    local.shutdown().unwrap();

    let local = replay(&temp.path().join("none"), &session_start("", "")).unwrap();
    assert!(local.client_folders.is_none());
    local.shutdown().unwrap();

    let root = temp.path().join("missing");
    let error = replay(
        &root,
        &format!(
            "{}[[session.start.symbol_files]]\nfile = 'symbol.bmp'\nfrom = 'windows/fixtures/none.png'\n",
            session_start("", "")
        ),
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "session.start.symbol_files entry 1 (file \"symbol.bmp\"): from \"windows/fixtures/none.png\" must be a file \
         inside the reference repository"
    );
}

/// A synthetic release whose equipment slot 1 holds familiars (FMS-020): familiar item 610 of kind 1, which levels to
/// 5 and starts at 70 % satiety, beside the testdata's other items.
const FAMILIAR: [(&str, &str); 7] = [
    ("profile/companions.toml", "[familiars]\nslot = 1\n"),
    (
        "profile/world/companions.toml",
        "[familiars]\nsatiety_start = 7000\n",
    ),
    (
        "tables/inventory_areas.toml",
        "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\nsize = 3\n\
         [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n\
         [[row]]\nid = 2\nkey = 'storage'\nkind = 'storage'\nsize = 8\n",
    ),
    (
        "tables/items.toml",
        "[[row]]\nid = 610\nname = 'item.test_familiar'\nslots = [1]\nfamiliar = 'familiar'\nfamiliar_kind = 1\n\
         [[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\nslots = [0]\n\
         [[row]]\nid = 2001\nname = 'item.simple_cloak'\ncategory = 'armour'\nmodel = 2\nslots = [1]\n\
         [[row]]\nid = 2002\nname = 'item.cloth_mantle'\ncategory = 'armour'\nmodel = 3\nslots = [2]\n",
    ),
    (
        "tables/companion_kinds.toml",
        "[[row]]\nid = 1\nkey = 'test_kind'\nrole = 'familiar'\ntemplate = 1\nitem = 610\nlevel_max = 5\n",
    ),
    (
        "tables/npc_templates.toml",
        "[[row]]\nid = 1\nkind = 'npc'\nname = 'npc.keeper'\n",
    ),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\nhp_max = 100\naggression = 'passive'\n",
    ),
];

/// Starts a setup whose character wears `item` in equipment slot `slot`, with `familiar` (TOML lines) on the
/// character, and returns the replay with the serial of the worn item and the familiar records the character holds.
fn familiar_replay(
    root: &Path,
    (slot, item): (u8, u32),
    familiar: &str,
) -> Result<(Embedded, u64, Vec<cs_storage::FamiliarRecord>)> {
    let start =
        format!("[session.start]\n{CHARACTER}equipment = [{{ slot = {slot}, item = {item} }}]\n{familiar}");
    // The kind's template's name, in English.
    let names = strings::parse_source("en", "npc", b"\"npc.keeper\" = 'Keeper'\n").unwrap();
    let names = (
        strings::asset_path("en", "npc").unwrap(),
        strings::write(&names).unwrap(),
    );
    let release = release(
        &root.join("content"),
        None,
        "per_level",
        &FAMILIAR,
        &[(&names.0, &names.1)],
    );
    let local = replay_release(root, &start, &release)?;
    let (id, _) = local.replay.unwrap();
    let storage = local.server.storage();
    let character = local
        .runtime
        .block_on(storage.load_character(id).unwrap())
        .unwrap()
        .unwrap();
    let serial = character
        .state
        .inventory
        .iter()
        .find(|entry| {
            entry.place
                == ItemPlace {
                    area: 0,
                    index: slot.into(),
                }
        })
        .unwrap()
        .item
        .serial;
    let records = local
        .runtime
        .block_on(storage.load_familiars(id).unwrap())
        .unwrap();
    Ok((local, serial, records))
}

/// Q-1735 (REF-020A, FMS-010): the familiar item worn in `familiars.slot` gets the server's record for its kind, keyed
/// by the item's serial: its kind's defaults (`Familiar<kind ID>` (Q-1740), level 1, no experience, `familiars.satiety_start`,
/// hp from its template's stats, no stance), or the name, level and satiety the character's `familiar` gives. The server sends
/// it in the full list a client gets at entry (FMS-012).
#[test]
fn q1735_worn_familiar_gets_the_server_record_with_kind_defaults_or_the_start_values() {
    let temp = tempfile::tempdir().unwrap();
    let (local, serial, records) = familiar_replay(&temp.path().join("defaults"), (1, 610), "").unwrap();
    let (id, _) = local.replay.unwrap();
    let [record] = records.as_slice() else {
        panic!("{records:?}")
    };
    assert_eq!(
        (
            record.serial,
            record.kind,
            record.name.as_str(),
            record.level,
            record.experience,
            record.satiety,
            record.stance.as_deref(),
            record.holder,
            record.died_at,
        ),
        (serial, 1, "Familiar1", 1, 0, 7000, None, Some(id), None)
    );
    // The template's `npc_combat` hp (the kind gives none).
    assert_eq!(record.hp, 100);
    let (entry, _) = enter_own(&local);
    let listed: Vec<_> = entry
        .companion_state
        .iter()
        .filter_map(|message| match message {
            ServerMessage::FamiliarRecords(list) => Some(list.records.iter()),
            _ => None,
        })
        .flatten()
        .map(|record| (record.serial, record.kind, record.level, record.satiety))
        .collect();
    assert_eq!(listed, [(serial, 1, 1, 7000)]);
    local.shutdown().unwrap();

    let (local, serial, records) = familiar_replay(
        &temp.path().join("given"),
        (1, 610),
        "familiar = { name = 'Juniper', level = 5, satiety = 25 }\n",
    )
    .unwrap();
    let [record] = records.as_slice() else {
        panic!("{records:?}")
    };
    assert_eq!(
        (
            record.serial,
            record.name.as_str(),
            record.name_key.as_str(),
            record.level,
            record.satiety
        ),
        (serial, "Juniper", "juniper", 5, 2500)
    );
    local.shutdown().unwrap();

    // Another item in the familiar slot gets no record.
    let (local, _, records) = familiar_replay(&temp.path().join("cloak"), (1, 2001), "").unwrap();
    assert!(records.is_empty(), "{records:?}");
    local.shutdown().unwrap();

    for (case, worn, familiar, expected) in [
        (
            "high",
            (1, 610),
            "familiar = { level = 6 }\n",
            "the worn familiar 610 has no record of kind 1 at level 6: the kind is not a familiar kind of \
             companion_kinds, the level is outside 1 to its level_max, or its template has no NPC row",
        ),
        (
            "unworn",
            (1, 2001),
            "familiar = { name = 'Juniper' }\n",
            "session.start.character.familiar needs a familiar item worn in familiars.slot",
        ),
        (
            "elsewhere",
            (0, 1001),
            "familiar = { name = 'Juniper' }\n",
            "session.start.character.familiar needs a familiar item worn in familiars.slot",
        ),
    ] {
        let error = familiar_replay(&temp.path().join(case), worn, familiar)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), expected, "{case}");
    }
}

/// Q-1735 (REF-020A, FMS-020): a start that wears familiar item 610 in `familiars.slot` (by the slot's key) with a
/// `familiar` record, and carries a stack of summon scrolls (item 620, whose `use_skill` 71 is a familiar `summon`
/// effect), gets the familiar summoned when its client uses a scroll as a hot-key slot does (`ItemUse` of the bag
/// place): the use is accepted and the server sends the summoned familiar's `CompanionInfo` for the worn item's
/// serial.
#[test]
fn q1735_fms_020_a_summon_item_used_from_the_bag_summons_the_worn_familiar() {
    let mut files = FAMILIAR.to_vec();
    files[3] = (
        "tables/items.toml",
        "[[row]]\nid = 610\nname = 'item.test_familiar'\nslots = [1]\nfamiliar = 'familiar'\nfamiliar_kind = 1\n\
         [[row]]\nid = 620\nname = 'item.test_call'\nstack_max = 10\nuse_skill = 71\n\
         [[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\nslots = [0]\n\
         [[row]]\nid = 2001\nname = 'item.simple_cloak'\ncategory = 'armour'\nmodel = 2\nslots = [1]\n\
         [[row]]\nid = 2002\nname = 'item.cloth_mantle'\ncategory = 'armour'\nmodel = 3\nslots = [2]\n",
    );
    files.extend([
        (
            "tables/skills.toml",
            "[[row]]\nid = 71\nname = 'test.quest'\naim = 'self'\naffects = 'self'\n",
        ),
        (
            "tables/skill_effects.toml",
            "[[row]]\nskill = 71\norder = 0\nkind = 'familiar'\nfamiliar_action = 'summon'\n",
        ),
    ]);
    let names = strings::parse_source("en", "npc", b"\"npc.keeper\" = 'Keeper'\n").unwrap();
    let names = (
        strings::asset_path("en", "npc").unwrap(),
        strings::write(&names).unwrap(),
    );
    let temp = tempfile::tempdir().unwrap();
    let release = release(
        &temp.path().join("content"),
        None,
        "per_level",
        &files,
        &[(&names.0, &names.1)],
    );
    let start = format!(
        "[session.start]\n{CHARACTER}equipment = [['back', 610]]\n\
         inventory = [{{ slot = 0, item = 620, count = 3 }}]\n\
         familiar = {{ name = 'Juniper', level = 1, satiety = 100 }}\n"
    );
    let local = replay_release(temp.path(), &start, &release).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    let serial_at = |area, index| {
        character
            .state
            .inventory
            .iter()
            .find(|entry| entry.place == ItemPlace { area, index })
            .map(|entry| entry.item.serial)
            .unwrap()
    };
    let (worn, scroll) = (serial_at(0, 1), serial_at(1, 0));
    let mut own = Own::enter(&local);
    own.send(cs_proto::ClientMessage::ItemUse(cs_proto::ItemUse {
        seq: 7,
        at: cs_proto::Pos { area: 1, index: 0 },
        serial: scroll,
        target: None,
        point: None,
        status: None,
    }));
    let outcome = own.receives(
        &local,
        "the use's result and the summon",
        |message| match message {
            ServerMessage::ItemResult(result) if result.seq == 7 && result.code != cs_proto::ItemCode::Ok => {
                Some(Err(format!("item use refused: {:?}", result.code)))
            }
            ServerMessage::SkillFailed(failed) if failed.skill == 71 => Some(Err(format!(
                "summon refused: {:?} {:?}",
                failed.code, failed.detail
            ))),
            ServerMessage::CompanionInfo(info) if info.role == cs_proto::CompanionRole::Familiar => {
                Some(Ok((info.serial, info.name.to_string())))
            }
            _ => None,
        },
    );
    assert_eq!(outcome, Ok((Some(worn), "Juniper".to_owned())));
    local.shutdown().unwrap();
}

/// The capture's own character's client in the replay's world, for the tests of placed players' requests.
struct Own {
    bot: cs_bot::Bot,
    entity: EntityId,
}

impl Own {
    fn enter(local: &Embedded) -> Self {
        let (bot, enter, _) = local.runtime.block_on(login_own(local));
        Self {
            bot,
            entity: enter.entity,
        }
    }

    fn send(&self, message: cs_proto::ClientMessage) {
        self.bot.send(message).unwrap();
    }

    /// Reads what the character's client gets until `pick` picks a message, for at most ten seconds.
    fn receives<T>(
        &mut self,
        local: &Embedded,
        what: &str,
        mut pick: impl FnMut(&ServerMessage) -> Option<T>,
    ) -> T {
        local.runtime.block_on(async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                match tokio::time::timeout_at(deadline, self.bot.recv()).await {
                    Ok(Ok(message)) => {
                        if let Some(found) = pick(&message) {
                            return found;
                        }
                    }
                    Ok(Err(error)) => panic!("the character's client closed waiting for {what}: {error:?}"),
                    Err(_) => panic!("the character's client did not get {what}"),
                }
            }
        })
    }

    /// Fires `event` as the replay does at its time.
    fn fire(&self, local: &Embedded, event: Event) -> Result<Option<String>> {
        let mut placed: BTreeMap<_, _> = local
            .players
            .iter()
            .map(|(id, bot)| (id.clone(), Placed::player(bot)))
            .collect();
        local.fire(
            &event,
            EventContext {
                zone: 1,
                progress: (2, 0),
                heading: 0.0,
                own: self.entity,
                tick: 0,
                placed: &mut placed,
                index: 0,
            },
        )
    }
}

/// `count` placed level-1 party members, in the form the setups that start in a party give them.
fn party_members(count: usize) -> String {
    (1..=count)
        .map(|n| {
            format!(
                "[[session.start.placements]]\nid = 'member-{n}'\nkind = 'player'\nlevel = 1\nequipment = []\n\
                 party = true\nwithin = 10.0\n"
            )
        })
        .collect()
}

/// NQS-061 (REF-020A): the server takes one party invitation per `party.invite_interval` from an inviter and ignores
/// the rest without an answer. The replay forms the start's party by inviting each placed member in turn, spaced by
/// the server's interval (`party_invite_pacing`), and waits for each member's `PartyMember`: a party of eight (seven
/// placed level-1 members) forms as a party of two does.
#[test]
fn ref_020a_party_of_eight_forms_at_the_server_invite_interval() {
    let temp = tempfile::tempdir().unwrap();
    for members in [1, 7] {
        let start = placement_start(
            &format!(
                "[session.start.party]\nsize = {}\n{}",
                members + 1,
                party_members(members)
            ),
            "",
        );
        let local = replay(&temp.path().join(members.to_string()), &start).unwrap();
        let mut own = Own::enter(&local);
        let mut pacing = local.party_invite_pacing();
        assert_eq!(local.players.len(), members);
        for bot in local.players.values() {
            pacing.wait().unwrap();
            own.send(cs_proto::ClientMessage::PartyInvite(cs_proto::PartyInvite {
                name: bot.name.clone(),
            }));
            let joined = own.receives(
                &local,
                "the placed member's PartyMember",
                |message| match message {
                    ServerMessage::PartyMember(joined) if joined.member.id == bot.character.0 => Some(Ok(())),
                    ServerMessage::PartyRefused(refused) => Some(Err(refused.code)),
                    _ => None,
                },
            );
            assert_eq!(joined, Ok(()), "{} of {members}", bot.name);
        }
        local.shutdown().unwrap();
    }
}

/// Q-1890 (REF-020A, NQS-061, NQS-062): with `party.leader` naming a placed member, that member's client invites the
/// character first and then the other members in the setup's placement order (not their IDs' order), and they accept
/// its invitations. The character's client gets the leader's invitation; accepting it, it gets the party with the
/// leader first and itself next, then each later joiner; no `PartyLeader` reaches it, so no lead changes hands.
#[test]
fn q1890_a_placed_leader_invites_the_character_and_then_the_other_members() {
    let temp = tempfile::tempdir().unwrap();
    let members: String = [("mate", "Mate"), ("zed", "Zed"), ("amy", "Amy")]
        .into_iter()
        .map(|(id, name)| {
            format!(
                "[[session.start.placements]]\nid = '{id}'\nkind = 'player'\nname = '{name}'\nlevel = 1\n\
                 equipment = []\nparty = true\nwithin = 10.0\n"
            )
        })
        .collect();
    let start = placement_start(
        &format!("[session.start.party]\nsize = 4\nleader = 'mate'\n{members}"),
        "",
    );
    let local = replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    let invitees: Vec<_> = local
        .led_party_invitees()
        .into_iter()
        .map(|bot| bot.name.as_str())
        .collect();
    assert_eq!(invitees, ["Zed", "Amy"]);
    let mate = local.players.get("mate").unwrap();
    let (own_id, _) = local.replay.unwrap();
    let name = |id: u64| {
        if id == own_id.0 {
            local.character_name.clone()
        } else {
            local
                .players
                .values()
                .find(|bot| bot.character.0 == id)
                .map_or_else(|| format!("#{id}"), |bot| bot.name.clone())
        }
    };
    // The party messages the character's client gets, in order.
    let mut party = Vec::new();
    let mut seen = |message: &ServerMessage| match message {
        ServerMessage::PartyInfo(info) => party.push(format!("info, {} leads", name(info.leader))),
        ServerMessage::PartyMember(joined) => party.push(format!(
            "{}{}",
            joined.member.name,
            if joined.member.leader { " (leader)" } else { "" }
        )),
        ServerMessage::PartyLeader(leader) => party.push(format!("{} takes the lead", name(leader.member))),
        _ => {}
    };
    let mut pacing = local.party_invite_pacing();
    pacing.wait().unwrap();
    assert_eq!(local.leader_invite(&local.character_name).unwrap().name, "Mate");
    let from = own.receives(&local, "the leader's PartyInvited", |message| {
        seen(message);
        match message {
            ServerMessage::PartyInvited(invited) => Some(invited.from),
            _ => None,
        }
    });
    assert_eq!(from, mate.character.0);
    own.send(cs_proto::ClientMessage::PartyAnswer(cs_proto::PartyAnswer {
        from,
        accept: true,
        blocked: false,
    }));
    own.receives(&local, "the character's own PartyMember", |message| {
        seen(message);
        matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == own_id.0).then_some(())
    });
    for bot in local.led_party_invitees() {
        pacing.wait().unwrap();
        local.leader_invite(&bot.name).unwrap();
        own.receives(&local, "the joiner's PartyMember", |message| {
            seen(message);
            matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == bot.character.0)
                .then_some(())
        });
    }
    // A second's worth of later messages: still no lead hand-over.
    local.runtime.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while let Ok(message) = own.bot.recv().await {
                seen(&message);
            }
        })
        .await;
    });
    assert_eq!(
        party,
        [
            "info, Mate leads".to_owned(),
            "Mate (leader)".to_owned(),
            local.character_name.clone(),
            "Zed".to_owned(),
            "Amy".to_owned(),
        ]
    );
    assert!(mate.refusals().is_empty());
    local.shutdown().unwrap();
}

/// Q-1975 (REF-020A, NQS-061, NQS-062): with `party.character = false` the start's party is the placements' alone:
/// `size` counts them, the placed leader invites the others in placement order and they accept, and the character's
/// client hears nothing of it. When the leader later invites the character (an invitation of its steps), its client
/// gets the party the placements formed, led by that placement, with the character joining last.
#[test]
fn q1975_a_start_party_without_the_character_is_the_placements_led_by_the_named_one() {
    let temp = tempfile::tempdir().unwrap();
    let members: String = [("mate", "Mate"), ("zed", "Zed"), ("amy", "Amy")]
        .into_iter()
        .map(|(id, name)| {
            format!(
                "[[session.start.placements]]\nid = '{id}'\nkind = 'player'\nname = '{name}'\nlevel = 1\n\
                 equipment = []\nparty = true\nwithin = 10.0\n"
            )
        })
        .collect();
    let party = |extra: &str| {
        placement_start(
            &format!("[session.start.party]\nsize = 3\nleader = 'mate'\n{extra}{members}"),
            "",
        )
    };
    // With the character (the default), three placements do not fit a party of three.
    let error = replay(&temp.path().join("default"), &party(""))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("party.size is smaller"), "{error}");
    let local = replay(&temp.path().join("placed"), &party("character = false\n")).unwrap();
    assert!(!local.party_character);
    assert_eq!(local.players.len(), 3);
    let mut own = Own::enter(&local);
    let (own_id, _) = local.replay.unwrap();
    let name = |id: u64| {
        if id == own_id.0 {
            local.character_name.clone()
        } else {
            local
                .players
                .values()
                .find(|bot| bot.character.0 == id)
                .map_or_else(|| format!("#{id}"), |bot| bot.name.clone())
        }
    };
    let mut party = Vec::new();
    let mut seen = |message: &ServerMessage| match message {
        ServerMessage::PartyInfo(info) => party.push(format!("info, {} leads", name(info.leader))),
        ServerMessage::PartyMember(joined) => party.push(format!(
            "{}{}",
            joined.member.name,
            if joined.member.leader { " (leader)" } else { "" }
        )),
        ServerMessage::PartyLeader(leader) => party.push(format!("{} takes the lead", name(leader.member))),
        ServerMessage::PartyInvited(invited) => party.push(format!("invited by {}", name(invited.from))),
        _ => {}
    };
    let mut pacing = local.party_invite_pacing();
    local.form_placed_party(&mut pacing).unwrap();
    // A second's worth of messages: the character is in no party and invited to none.
    local.runtime.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while let Ok(message) = own.bot.recv().await {
                seen(&message);
            }
        })
        .await;
    });
    pacing.wait().unwrap();
    assert_eq!(local.leader_invite(&local.character_name).unwrap().name, "Mate");
    let from = own.receives(&local, "the leader's PartyInvited", |message| match message {
        ServerMessage::PartyInvited(invited) => Some(invited.from),
        _ => None,
    });
    assert_eq!(from, local.players.get("mate").unwrap().character.0);
    own.send(cs_proto::ClientMessage::PartyAnswer(cs_proto::PartyAnswer {
        from,
        accept: true,
        blocked: false,
    }));
    own.receives(&local, "the character's own PartyMember", |message| {
        seen(message);
        matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == own_id.0).then_some(())
    });
    assert_eq!(
        party,
        [
            "info, Mate leads".to_owned(),
            "Mate (leader)".to_owned(),
            "Zed".to_owned(),
            "Amy".to_owned(),
            local.character_name.clone(),
        ]
    );
    assert!(local.players.get("mate").unwrap().refusals().is_empty());
    local.shutdown().unwrap();
}

/// Q-1836 (REF-020A, NQP-060): placed players start from their race and class creation base stats, as the character
/// does, so on rules that derive the maximums from stats ([`BASE_STATS_FILES`]: hp_max 10 × stamina, at least 1, and
/// mp_max 5 × focus) a level-1 placement with no class gets the character's class base and full HP and MP. The
/// `PartyMember` records the character's client gets for a party led by a placed member carry those maximums: with
/// an empty stat list they were hp 1/1 and mp 0/0, and NQP-060 leaves a row's MP bar empty for a member with mp_max 0.
#[test]
fn q1836_placed_party_members_get_the_creation_base_hp_and_mp() {
    let temp = tempfile::tempdir().unwrap();
    let (local, members) = placed_party_vitals(temp.path(), &party_members(3));
    // Class 1's creation base is strength, stamina and focus 10: hp_max 100 and mp_max 50, both full.
    let full = |name: &str| (name.to_owned(), 100, 100, 50, 50);
    assert_eq!(
        members,
        [
            full("Replay Player 1"),
            full(&local.character_name),
            full("Replay Player 2"),
            full("Replay Player 3"),
        ]
    );
    local.shutdown().unwrap();
}

/// Q-1906 (REF-020A, NQP-060): a placed player's `hp_fraction` and `mp_fraction` set its current HP and MP to those
/// shares of its derived maximums, rounded down as the server's own percentages of a maximum are (at least 1 HP for
/// a share above 0), so its party row is part-full: the `PartyMember` the character's client gets and the placed
/// player's own entry carry them. Members that leave both out keep full bars.
#[test]
fn q1906_placed_party_member_fractions_set_its_hp_and_mp() {
    let temp = tempfile::tempdir().unwrap();
    let placements = party_members(3).replacen(
        "id = 'member-2'\n",
        "id = 'member-2'\nhp_fraction = 0.75\nmp_fraction = 0.25\n",
        1,
    );
    let (local, members) = placed_party_vitals(temp.path(), &placements);
    // hp_max 100 and mp_max 50 (class 1's creation base): 75 HP, and 12.5 MP rounded down to 12. The realm
    // regenerates, so by the time the party forms the part-full member may have gained a little: its row is checked
    // as part-full from the placed values up, and its own entry below, sent before any regeneration, exactly.
    let full = |name: &str| (name.to_owned(), 100, 100, 50, 50);
    let [first, character, (name, hp, hp_max, mp, mp_max), last] = members.as_slice() else {
        panic!("four party members: {members:?}");
    };
    assert_eq!(
        [first, character, last],
        [
            &full("Replay Player 1"),
            &full(&local.character_name),
            &full("Replay Player 3")
        ]
    );
    assert_eq!((name.as_str(), *hp_max, *mp_max), ("Replay Player 2", 100, 50));
    assert!((75..100).contains(hp) && (12..50).contains(mp), "{members:?}");
    let own = |id: &str| {
        let state = &local.players[id].enter.self_state;
        (state.hp, state.hp_max, state.mp, state.mp_max)
    };
    assert_eq!(own("member-2"), (75, 100, 12, 50));
    assert_eq!(own("member-3"), (100, 100, 50, 50));
    local.shutdown().unwrap();
}

/// The `PartyMember` records a client gets, as (name, hp, hp_max, mp, mp_max).
type MemberVitals = Vec<(String, u32, u32, u32, u32)>;

/// A level-1 class-1 start on [`BASE_STATS_FILES`] whose party of four is led by the placed `member-1` of
/// `placements`, with the `PartyMember` records the character's client gets as the party forms, as (name, hp,
/// hp_max, mp, mp_max).
fn placed_party_vitals(root: &Path, placements: &str) -> (Embedded, MemberVitals) {
    let start = format!(
        "[session.start]\n[session.start.character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 1\n\
         position = [5, 0, 5]\nheading = 0\n[session.start.party]\nsize = 4\nleader = 'member-1'\n{placements}"
    );
    let local = replay_files(root, &start, (None, "per_level"), BASE_STATS_FILES).unwrap();
    let mut own = Own::enter(&local);
    let (own_id, _) = local.replay.unwrap();
    // Each PartyMember the character's client gets: (name, hp, hp_max, mp, mp_max).
    let mut members = Vec::new();
    let mut seen = |message: &ServerMessage| {
        if let ServerMessage::PartyMember(joined) = message {
            let m = &joined.member;
            members.push((m.name.clone(), m.hp, m.hp_max, m.mp, m.mp_max));
        }
    };
    let mut pacing = local.party_invite_pacing();
    pacing.wait().unwrap();
    local.leader_invite(&local.character_name).unwrap();
    let from = own.receives(&local, "the leader's PartyInvited", |message| match message {
        ServerMessage::PartyInvited(invited) => Some(invited.from),
        _ => None,
    });
    own.send(cs_proto::ClientMessage::PartyAnswer(cs_proto::PartyAnswer {
        from,
        accept: true,
        blocked: false,
    }));
    own.receives(&local, "the character's own PartyMember", |message| {
        seen(message);
        matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == own_id.0).then_some(())
    });
    for bot in local.led_party_invitees() {
        pacing.wait().unwrap();
        local.leader_invite(&bot.name).unwrap();
        own.receives(&local, "the joiner's PartyMember", |message| {
            seen(message);
            matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == bot.character.0)
                .then_some(())
        });
    }
    drop(own);
    (local, members)
}

/// Q-1894 (REF-020A, NQS-061): with the character leading (no `party.leader`), the replay invites the members in the
/// setup's placement order too, not their IDs' order, and each accepts in turn, so the client lists the character
/// first and then the members in placement order.
#[test]
fn q1894_the_character_invites_the_members_in_placement_order() {
    let temp = tempfile::tempdir().unwrap();
    // Placement order Zed, Amy, Mate; ID order amy, mate, zed.
    let members: String = [("zed", "Zed"), ("amy", "Amy"), ("mate", "Mate")]
        .into_iter()
        .map(|(id, name)| {
            format!(
                "[[session.start.placements]]\nid = '{id}'\nkind = 'player'\nname = '{name}'\nlevel = 1\n\
                 equipment = []\nparty = true\nwithin = 10.0\n"
            )
        })
        .collect();
    let start = placement_start(&format!("[session.start.party]\nsize = 4\n{members}"), "");
    let local = replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    assert!(local.party_leader.is_none());
    assert!(local.led_party_invitees().is_empty());
    let invitees = local.party_invitees();
    let names: Vec<_> = invitees.iter().map(|bot| bot.name.as_str()).collect();
    assert_eq!(names, ["Zed", "Amy", "Mate"]);
    let (own_id, _) = local.replay.unwrap();
    // The members the character's client sees join, in order.
    let mut joined = Vec::new();
    let mut pacing = local.party_invite_pacing();
    for bot in invitees {
        pacing.wait().unwrap();
        own.send(cs_proto::ClientMessage::PartyInvite(cs_proto::PartyInvite {
            name: bot.name.clone(),
        }));
        let result = own.receives(
            &local,
            "the invited member's PartyMember",
            |message| match message {
                ServerMessage::PartyMember(member) if member.member.id != own_id.0 => {
                    joined.push(member.member.name.clone());
                    (member.member.id == bot.character.0).then_some(Ok(()))
                }
                ServerMessage::PartyRefused(refused) => Some(Err(refused.code)),
                _ => None,
            },
        );
        assert_eq!(result, Ok(()), "{}", bot.name);
    }
    assert_eq!(joined, ["Zed", "Amy", "Mate"]);
    local.shutdown().unwrap();
}

/// Q-1897's synthetic content: a character seal whose sealed item is 3001, a weapon (1001) worn in equipment slot 0,
/// and [`BASE_STATS_FILES`]'s stats.
const SEAL_FILES: [(&str, &str); 3] = [
    (
        "profile/item_extras.toml",
        "[char_seal]\nenabled = true\nseal_items = [3000]\nsealed_items = [3001]\nresult = 3001\n",
    ),
    ("profile/world/item_extras.toml", "[char_seal]\nmin_level = 1\n"),
    (
        "tables/items.toml",
        "[[row]]\nid = 1001\nname = 'item.synthetic_blade'\ncategory = 'weapon'\nmodel = 1\nslots = [0]\n\
         [[row]]\nid = 3000\nname = 'item.blank_seal'\n[[row]]\nid = 3001\nname = 'item.bound_seal'\n",
    ),
];

/// A level-12 start named `Keeper` with recorded stats, a worn weapon, the sealed item 3001 in bag slot 3 and a
/// weapon in bag slot 4, with `sealed` added, on an account of `slots` character slots.
fn sealed_replay(root: &Path, slots: u8, sealed: &str) -> Result<Embedded> {
    sealed_replay_with(root, slots, sealed, true)
}

/// As [`sealed_replay`], on a release whose `char_seal.enabled` is `enabled`.
fn sealed_replay_with(root: &Path, slots: u8, sealed: &str, enabled: bool) -> Result<Embedded> {
    let start = format!(
        "[session.start]\n\
         inventory = [{{ slot = 3, item = 3001, count = 1 }}, {{ slot = 4, item = 1001, count = 1 }}]\n\
         [session.start.character]\nname = 'Keeper'\nrace = 1\nclass = 2\nlevel = 12\nzone = 1\n\
         position = [5, 0, 5]\nheading = 0\nstats = {{ strength = 40, stamina = 12, focus = 7 }}\n\
         free_stat_points = 4\nequipment = [{{ slot = 0, item = 1001 }}]\n{sealed}"
    );
    let characters = format!("slots = {slots}\n");
    let seal = SEAL_FILES[0]
        .1
        .replace("enabled = true", &format!("enabled = {enabled}"));
    let mut files = BASE_STATS_FILES.to_vec();
    files.push((SEAL_FILES[0].0, seal.as_str()));
    files.extend(&SEAL_FILES[1..]);
    files.push(("profile/characters.toml", characters.as_str()));
    replay_files(root, &start, (None, "per_level"), &files)
}

/// The serial of the item in bag slot 3 of the replay character of `local`.
fn bag_slot_3_serial(local: &Embedded) -> u64 {
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    character
        .state
        .inventory
        .iter()
        .find(|held| held.place.area == 1 && held.place.index == 3)
        .map(|held| held.item.serial)
        .unwrap()
}

/// Q-1905 (REF-020A `[server]`): on a release whose character seal is off, the replay's server answers the start's
/// sealed item's `SealInfoRequest` with `ItemResult Unavailable`. The start's `[server]` `"char_seal.enabled" = true`
/// runs the server with the seal on, so it answers with the sealed copy's `SealInfo`, and a setup note gives the
/// value with the release's. A key the release's server profile does not set is refused before the server starts.
#[test]
fn q1905_server_profile_value_turns_the_seal_on_for_the_replay() {
    let temp = tempfile::tempdir().unwrap();
    const ON: &str = "[session.start.server]\n\"char_seal.enabled\" = true\n\
                      server_notes = 'the fixture lookup was answered'\n";
    for (name, server, on) in [("release", "", false), ("start", ON, true)] {
        let local = sealed_replay_with(
            &temp.path().join(name),
            2,
            &format!("[[session.start.sealed]]\nslot = 3\n{server}"),
            false,
        )
        .unwrap();
        let serial = bag_slot_3_serial(&local);
        let mut own = Own::enter(&local);
        own.send(cs_proto::ClientMessage::SealInfoRequest(
            cs_proto::SealInfoRequest { seq: 7, serial },
        ));
        let answer = own.receives(&local, "the sealed item's answer", |message| match message {
            ServerMessage::SealInfo(info) => Some(Ok((info.serial, info.character.name.clone()))),
            ServerMessage::ItemResult(result) if result.seq == 7 => Some(Err(result.code)),
            _ => None,
        });
        let note = "session.start.server \"char_seal.enabled\" = true (was false) (Q-1905)";
        if on {
            assert_eq!(answer, Ok((serial, "Keeper2".to_owned())), "{name}");
            assert!(local.notes.iter().any(|line| line == note), "{:?}", local.notes);
            assert!(local.release_hash.is_some());
        } else {
            assert_eq!(answer, Err(cs_proto::ItemCode::Unavailable), "{name}");
            assert!(
                !local
                    .notes
                    .iter()
                    .any(|line| line.contains("session.start.server"))
            );
            assert_eq!(local.release_hash, None);
        }
        local.shutdown().unwrap();
    }
    // `char_seal.cost` is a server profile key the fixture release leaves at its default.
    let Err(error) = sealed_replay_with(
        &temp.path().join("unset"),
        2,
        "[session.start.server]\n\"char_seal.cost\" = 5\nserver_notes = 'a fixture note'\n",
        false,
    ) else {
        panic!("a key the release does not set was not refused");
    };
    assert_eq!(
        error.to_string(),
        "session.start.server \"char_seal.cost\": the release's server profile does not set it (Q-1905)"
    );
}

/// Q-1967: a namespaced constants table of the `name`/`value` layout.
const CONSTANTS_SCHEMA: &str = "[[column]]\nname = 'name'\ntype = 'string'\nkey = true\nmax_len = 64\n\
                                [[column]]\nname = 'value'\ntype = 'f64'\n";
const CONSTANTS_ROWS: &str =
    "[[row]]\nname = 'rule.switch'\nvalue = 1.0\n[[row]]\nname = 'rule.divisor'\nvalue = 6.0\n";

/// Q-1967 (REF-020A `[server]`): a key that is no profile key but names a row of a `<namespace>/constants` table
/// replaces that row's value in the replay's copy: the replay's server loads the given value, the other rows keep
/// theirs, and a setup note gives it with the release's. A `both` table reaches the replay's client as the same copy
/// (`client_release`); a `server` table does not. A key that is neither, and a value that is no number, are refused.
#[test]
fn q1967_server_key_replaces_a_constants_row_for_the_replay() {
    let temp = tempfile::tempdir().unwrap();
    let start = |server: &str| format!("{}{server}", session_start("", ""));
    let files = [
        ("profile/tables/rule/constants.schema.toml", CONSTANTS_SCHEMA),
        ("tables/rule/constants.toml", CONSTANTS_ROWS),
    ];
    let table = |local: &Embedded, key: &str| {
        super::super::constants::find(local.server.content(), key)
            .unwrap()
            .map(|row| (row.table, row.was))
    };
    for (name, role, client) in [
        ("both", cs_pack_core::Role::Both, true),
        ("server", cs_pack_core::Role::Server, false),
    ] {
        let root = temp.path().join(name);
        let roles = BTreeMap::from([("tables/rule/constants.cstbl", role)]);
        let release = release_roles(&root.join("content"), (None, "per_level"), &files, &[], &roles);
        let local = replay_release(
            &root,
            &start("[session.start.server]\n\"rule.switch\" = 0\nserver_notes = 'a fixture quote'\n"),
            &release,
        )
        .unwrap();
        assert_eq!(
            table(&local, "rule.switch"),
            Some(("rule/constants".into(), 0.0)),
            "{name}"
        );
        assert_eq!(
            table(&local, "rule.divisor"),
            Some(("rule/constants".into(), 6.0)),
            "{name}"
        );
        let note = "session.start.server \"rule.switch\" = 0 (was 1) in rule/constants (Q-1967)";
        assert!(local.notes.iter().any(|line| line == note), "{:?}", local.notes);
        assert!(local.release_hash.is_some());
        assert_eq!(local.client_release.is_some(), client, "{name}");
        if let Some(copy) = &local.client_release {
            let mounted = Content::open(copy).unwrap();
            let bytes = cs_profile::ProfileSource::read(
                mounted.as_ref(),
                "tables/rule/constants.cstbl",
                cs_profile::MAX_FILE_BYTES,
            )
            .unwrap();
            let read = cs_formats::table::Table::from_bytes(&bytes).unwrap();
            assert_eq!(
                read.get(KeyRef::Str("rule.switch"))
                    .and_then(|row| row.get("value")),
                Some(Value::F64(0.0))
            );
        }
        local.shutdown().unwrap();
    }
    let release = release_roles(
        &temp.path().join("refused/content"),
        (None, "per_level"),
        &files,
        &[],
        &BTreeMap::new(),
    );
    for (server, expected) in [
        (
            "\"rule.absent\" = 0\n",
            "session.start.server \"rule.absent\" is neither a server profile key nor a row of a constants table of \
             the release (Q-1905, Q-1967)",
        ),
        (
            "\"rule.switch\" = 'none'\n",
            "session.start.server \"rule.switch\" is not a server profile key, and a constants row takes a number \
             (Q-1905, Q-1967)",
        ),
    ] {
        let Err(error) = replay_release(
            &temp.path().join("refused"),
            &start(&format!(
                "[session.start.server]\n{server}server_notes = 'a fixture quote'\n"
            )),
            &release,
        ) else {
            panic!("{server} was not refused");
        };
        assert_eq!(error.to_string(), expected);
    }
}

/// Q-1897, Q-1899 (REF-020A `[[sealed]]`): the start's sealed bag item answers the seal lookup with a copy of the
/// start character: the server's `SealInfo` for the item's serial shows the start character's race, class, level,
/// stats and worn items under another name. The start character still logs in and enters the world, and the copy is
/// off its account (the character list holds the start character alone).
#[test]
fn q1899_sealed_item_answers_seal_info_with_a_copy_of_the_start_character() {
    let temp = tempfile::tempdir().unwrap();
    let local = sealed_replay(temp.path(), 2, "[[session.start.sealed]]\nslot = 3\n").unwrap();
    let (id, _) = local.replay.unwrap();
    let storage = local.server.storage();
    let character = local
        .runtime
        .block_on(storage.load_character(id).unwrap())
        .unwrap()
        .unwrap();
    let serial = character
        .state
        .inventory
        .iter()
        .find(|held| held.place.area == 1 && held.place.index == 3)
        .map(|held| held.item.serial)
        .unwrap();
    let worn: Vec<_> = character
        .state
        .inventory
        .iter()
        .filter(|held| held.place.area == 0)
        .map(|held| (held.place.area, held.place.index, held.item.item, held.item.count))
        .collect();
    assert_eq!(worn, [(0, 0, 1001, 1)]);
    let stats = stored_stats(&local);
    assert_eq!(stats, [(1, 40), (2, 12), (3, 7), (30, 4)]);
    let listed = local
        .runtime
        .block_on(
            storage
                .list_characters(character.account_id.unwrap(), character.world)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(listed.iter().map(|summary| summary.id).collect::<Vec<_>>(), [id]);

    let mut own = Own::enter(&local);
    own.send(cs_proto::ClientMessage::SealInfoRequest(
        cs_proto::SealInfoRequest { seq: 7, serial },
    ));
    let info = own.receives(&local, "the sealed item's SealInfo", |message| match message {
        ServerMessage::SealInfo(info) => Some(Ok(info.clone())),
        ServerMessage::ItemResult(result) if result.seq == 7 => Some(Err(result.code)),
        _ => None,
    });
    let info = info.unwrap();
    assert_eq!(info.serial, serial);
    let copy = &info.character;
    assert_ne!(copy.id, id.0);
    assert_ne!(copy.name, character.name);
    assert_eq!(copy.name, "Keeper2");
    assert_eq!(
        (copy.nation, copy.race, copy.class, copy.level, copy.zone),
        (
            character.nation,
            character.race,
            character.class,
            character.state.level,
            character.state.zone
        )
    );
    assert_eq!((copy.race, copy.class, copy.level), (1, 2, 12));
    let mut sealed_stats: Vec<_> = info.stats.iter().map(|stat| (stat.id, stat.value)).collect();
    sealed_stats.sort_unstable();
    assert_eq!(sealed_stats, stats);
    assert_eq!(info.free_stat_points, 4);
    let places: Vec<_> = info
        .places
        .iter()
        .map(|place| (place.pos.area, place.pos.index, place.item, place.count))
        .collect();
    assert_eq!(places, worn);
    assert!(
        local.notes.iter().any(|note| note.contains(
            "session.start.sealed slot 3: item 3001 holds a copy of the character named \"Keeper2\""
        )),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
}

/// Q-1897, Q-1899 (REF-020A): a sealed slot whose item is not a `char_seal.sealed_items` item, or an account with no
/// free character slot for the copy, is a setup error.
#[test]
fn q1899_sealed_slot_needs_a_sealed_item_and_a_free_character_slot() {
    let temp = tempfile::tempdir().unwrap();
    for (slots, sealed, expected) in [
        (
            2,
            "[[session.start.sealed]]\nslot = 4\n",
            "session.start.sealed slot 4 holds item 1001, which is not a char_seal.sealed_items item (Q-1897)",
        ),
        (
            1,
            "[[session.start.sealed]]\nslot = 3\n",
            "session.start.sealed slot 3: the character's account has no free character slot for its sealed copy \
             (characters.slots = 1) (Q-1899)",
        ),
    ] {
        let root = temp.path().join(format!("{slots}-{}", sealed.len()));
        let Err(error) = sealed_replay(&root, slots, sealed) else {
            panic!("{sealed} on {slots} slots was not refused");
        };
        assert_eq!(error.to_string(), expected);
    }
}

/// A placed player one metre from the character, named `name`.
fn near(id: &str, name: &str) -> String {
    format!("[[session.start.placements]]\nid = '{id}'\nkind = 'player'\nname = '{name}'\nground = [6, 5]\n")
}

/// REF-020A: the trade events are the placed player's trade requests. `trade_request` asks the character (its client
/// gets the request box's `TradeAsked`); `trade_offer` puts the stack the replay seeded in the bot's bag into the open
/// trade (the character's client gets the partner's `TradeOffers`); `trade_decide` confirms the open trade, or
/// accepts the character's own request (the trade window opens); `trade_cancel` ends it. Each without a trade to act
/// on is refused, naming the event and placement.
#[test]
fn ref_020a_trade_events_are_the_placed_player_requests() {
    let temp = tempfile::tempdir().unwrap();
    let start = placement_start(
        &near("trader", "Trader"),
        "[[session.start.server_events]]\nt = 1\nevent = 'trade_offer'\nfrom = 'trader'\nitem = 1001\ncount = 1\n",
    );
    let local = replay(temp.path(), &start).unwrap();
    let trader = local.players.get("trader").unwrap();
    assert_eq!(trader.goods.len(), 1, "the offered stack is seeded in the bag");
    let mut own = Own::enter(&local);
    // The placed player's entry starts the release's automatic quest offer (NQS-051), whose storage write holds its
    // trades (`Busy`) until the zone's transfer pass, every 20 ms on the server's clock, takes the write's result. A
    // replay's events come after steps that run that clock; here the server's clock runs on as a step's does, settling
    // each millisecond, so the write is taken before the first request however slowly the harness runs.
    local.runtime.advance_by(Duration::from_millis(100)).unwrap();
    let from = || "trader".to_owned();
    let refused = own.fire(&local, Event::TradeDecide { from: from() }).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "trade_decide from \"trader\": the placed player has no trade to accept or confirm"
    );
    own.fire(&local, Event::TradeRequest { from: from() }).unwrap();
    let asked = own.receives(&local, "TradeAsked", |message| match message {
        ServerMessage::TradeAsked(asked) => Some((asked.from, asked.name.clone())),
        _ => None,
    });
    assert_eq!(asked, (trader.enter.entity, "Trader".to_owned()));
    own.send(cs_proto::ClientMessage::TradeAnswer(cs_proto::TradeAnswer {
        accept: true,
    }));
    own.fire(
        &local,
        Event::TradeOffer {
            from: from(),
            item: 1001,
            count: 1,
        },
    )
    .unwrap();
    let offered = own.receives(&local, "the partner's TradeOffers", |message| match message {
        ServerMessage::TradeOffers(offers) if offers.side == cs_proto::TradeSide::Partner => Some(
            offers
                .items
                .iter()
                .map(|entry| (entry.inst.item, entry.inst.count))
                .collect::<Vec<_>>(),
        ),
        _ => None,
    });
    assert_eq!(offered, [(1001, 1)]);
    own.fire(&local, Event::TradeDecide { from: from() }).unwrap();
    own.receives(&local, "the partner's decision", |message| match message {
        ServerMessage::TradeState(state) => state.decided_partner.then_some(()),
        _ => None,
    });
    own.fire(&local, Event::TradeCancel { from: from() }).unwrap();
    let ended = own.receives(&local, "the trade's end", |message| match message {
        ServerMessage::TradeState(state) if state.state == cs_proto::TradePhase::None => Some(state.reason),
        _ => None,
    });
    assert_eq!(ended, Some(cs_proto::TradeReason::Cancelled));
    // The character asks; the placed player's `trade_decide` accepts, and the trade window opens.
    own.send(cs_proto::ClientMessage::TradeAsk(cs_proto::TradeAsk {
        target: trader.enter.entity,
    }));
    own.receives(&local, "the waiting state", |message| match message {
        ServerMessage::TradeState(state) => (state.state == cs_proto::TradePhase::Waiting).then_some(()),
        _ => None,
    });
    // The placed player's own asked state, which the server sends it before the character's waiting state; its
    // client records the state before passing the message on, so `trade_decide` then sees the request.
    local
        .runtime
        .block_on(trader.answer(|message| match message {
            ServerMessage::TradeState(state) => {
                (state.state == cs_proto::TradePhase::Asked).then_some(Ok(()))
            }
            _ => None,
        }))
        .expect("the placed player was not asked");
    assert_eq!(trader.trade_phase(), cs_proto::TradePhase::Asked);
    own.fire(&local, Event::TradeDecide { from: from() }).unwrap();
    own.receives(&local, "the open trade window", |message| match message {
        ServerMessage::TradeState(state) => (state.state == cs_proto::TradePhase::Open).then_some(()),
        _ => None,
    });
    own.fire(&local, Event::TradeCancel { from: from() }).unwrap();
    let refused = own.fire(&local, Event::TradeCancel { from: from() }).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "trade_cancel from \"trader\": the placed player has no trade to cancel"
    );
    local.shutdown().unwrap();
}

/// REF-020A: a `trade_offer` of an item the release does not have is refused when the placement is seeded, naming the
/// placement and the item.
#[test]
fn ref_020a_trade_offer_of_an_unknown_item_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let start = placement_start(
        &near("trader", "Trader"),
        "[[session.start.server_events]]\nt = 1\nevent = 'trade_offer'\nfrom = 'trader'\nitem = 999999\ncount = 1\n",
    );
    let error = replay(temp.path(), &start).err().unwrap().to_string();
    assert_eq!(error, "placement \"trader\": unmapped item id 999999");
}

/// REF-020A, NQP-064: `party_invite` is the placed player's party invitation to the character, whose client gets the
/// invitation box's `PartyInvited`.
#[test]
fn ref_020a_party_invite_is_the_placed_player_invitation() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &placement_start(&near("host", "Host"), "")).unwrap();
    let host = local.players.get("host").unwrap();
    let mut own = Own::enter(&local);
    own.fire(&local, Event::PartyInvite { from: "host".into() })
        .unwrap();
    let invited = own.receives(&local, "PartyInvited", |message| match message {
        ServerMessage::PartyInvited(invited) => Some((invited.from, invited.name.clone())),
        _ => None,
    });
    assert_eq!(invited, (host.character.0, "Host".to_owned()));
    local.shutdown().unwrap();
}

/// Clan tiers with one (6) that allows alliances.
const ALLIANCE_TIERS: [(&str, &str); 1] = [(
    "tables/clan_tiers.toml",
    "[[row]]\nid = 1\n[[row]]\nid = 2\n[[row]]\nid = 5\ndisplay_grade = 1\n[[row]]\nid = 6\nfeatures = ['alliance']\n",
)];

/// The ID of the stored clan whose chief is `chief`.
fn clan_of(local: &Embedded, chief: CharId) -> u32 {
    stored_clans(local)
        .into_iter()
        .find(|clan| clan.chief == chief)
        .unwrap()
        .id
}

/// Whether `message` lists `clan` as an ally.
fn allies(message: &ServerMessage, clan: u32) -> Option<bool> {
    match message {
        ServerMessage::ClanRelations(relations) => {
            Some(relations.relations.iter().any(|relation| {
                relation.clan == clan && relation.kind == cs_proto::ClanRelationKind::Alliance
            }))
        }
        _ => None,
    }
}

/// REF-020A, CSS-070, CSS-071: a placed player an alliance event names leads a clan of its own, of the lowest tier that
/// allows alliances. `alliance_invite` is its invitation to the character's clan (the character's client gets the
/// invitation box's `AllianceInvited`); `alliance_join` is the joining clan's chief accepting the invitation of the
/// alliance's `main` (a placed chief here; the character's client sees the clan among its allies); `alliance_leave`
/// is that chief taking its clan out. The character as `main` is the character's own invitation: the clan's chief
/// accepts it.
#[test]
fn ref_020a_alliance_events_are_the_placed_chiefs_requests() {
    let temp = tempfile::tempdir().unwrap();
    let placements = format!(
        "[session.start.clan]\nrole = 'chief'\ntype = 6\n{}{}{}",
        near("leader", "Leader"),
        near("joiner", "Joiner"),
        near("second", "Second"),
    );
    let events = "[[session.start.server_events]]\nt = 1\nevent = 'alliance_invite'\nfrom = 'leader'\n\
                  [[session.start.server_events]]\nt = 2\nevent = 'alliance_join'\nclan = 'joiner'\nmain = 'leader'\n\
                  [[session.start.server_events]]\nt = 3\nevent = 'alliance_leave'\nclan = 'joiner'\n\
                  [[session.start.server_events]]\nt = 4\nevent = 'alliance_join'\nclan = 'second'\n";
    let local = replay_files(
        temp.path(),
        &placement_start(&placements, events),
        (None, "per_level"),
        &ALLIANCE_TIERS,
    )
    .unwrap();
    let chief = |id: &str| local.players.get(id).unwrap().character;
    let joiner = clan_of(&local, chief("joiner"));
    for id in ["leader", "joiner", "second"] {
        let clan = stored_clans(&local)
            .into_iter()
            .find(|clan| clan.chief == chief(id))
            .unwrap();
        assert_eq!(clan.tier, 6, "{id}");
    }
    let mut own = Own::enter(&local);
    own.fire(
        &local,
        Event::AllianceInvite {
            from: "leader".into(),
        },
    )
    .unwrap();
    let invited = own.receives(&local, "AllianceInvited", |message| match message {
        ServerMessage::AllianceInvited(invited) => Some((invited.invite, invited.chief.clone())),
        _ => None,
    });
    assert_eq!(invited.1, "Leader");
    own.send(cs_proto::ClientMessage::AllianceAnswer(
        cs_proto::AllianceAnswer {
            invite: invited.0,
            accept: true,
        },
    ));
    own.receives(&local, "the alliance_join result", |message| match message {
        ServerMessage::SocialResult(result) if result.action == cs_proto::SocialAction::AllianceJoin => {
            assert_eq!(result.code, cs_proto::SocialCode::Ok);
            Some(())
        }
        _ => None,
    });
    own.fire(
        &local,
        Event::AllianceJoin {
            clan: "joiner".into(),
            main: Some("leader".into()),
        },
    )
    .unwrap();
    own.receives(&local, "the joined clan among the allies", |message| {
        allies(message, joiner).filter(|&allied| allied)
    });
    own.fire(
        &local,
        Event::AllianceLeave {
            clan: "joiner".into(),
        },
    )
    .unwrap();
    own.receives(&local, "the clan gone from the allies", |message| {
        allies(message, joiner).filter(|&allied| !allied)
    });
    // The character's clan leads no alliance (the placed leader's does): its invitation is refused.
    let second = local.alliance_join_target("second").unwrap();
    own.send(cs_proto::ClientMessage::AllianceInvite(
        cs_proto::AllianceInvite { target: second },
    ));
    let code = own.receives(&local, "the invitation's refusal", |message| match message {
        ServerMessage::SocialResult(result) if result.action == cs_proto::SocialAction::AllianceInvite => {
            Some(result.code)
        }
        _ => None,
    });
    assert_eq!(code, cs_proto::SocialCode::NoPermission);
    local.shutdown().unwrap();
}

/// REF-020A, CSS-070: `alliance_join` without `main` (or with `character`) joins the character's alliance: the
/// replay's own client invites the clan's chief, who accepts, and the character's client sees the clan among its
/// allies. The server event alone cannot send the character's invitation.
#[test]
fn ref_020a_alliance_join_into_the_character_alliance_takes_its_invitation() {
    let temp = tempfile::tempdir().unwrap();
    let placements = format!(
        "[session.start.clan]\nrole = 'chief'\ntype = 6\n{}",
        near("joiner", "Joiner")
    );
    let events = "[[session.start.server_events]]\nt = 1\nevent = 'alliance_join'\nclan = 'joiner'\nmain = 'character'\n";
    let local = replay_files(
        temp.path(),
        &placement_start(&placements, events),
        (None, "per_level"),
        &ALLIANCE_TIERS,
    )
    .unwrap();
    let joiner = clan_of(&local, local.players.get("joiner").unwrap().character);
    let mut own = Own::enter(&local);
    let event = || Event::AllianceJoin {
        clan: "joiner".into(),
        main: None,
    };
    let error = own.fire(&local, event()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("alliance_join into the character's alliance needs the character's invitation"),
        "{error}"
    );
    let target = local.alliance_join_target("joiner").unwrap();
    own.send(cs_proto::ClientMessage::AllianceInvite(
        cs_proto::AllianceInvite { target },
    ));
    local.alliance_joined("joiner").unwrap();
    own.receives(&local, "the joined clan among the allies", |message| {
        allies(message, joiner).filter(|&allied| allied)
    });
    local.shutdown().unwrap();
}

/// REF-020A, CSS-131, CSS-132: `room_join` is the placed player entering the character's chat room (the character's
/// client gets `RoomEvent { joined }` with its name) and `room_chat` its line there (`RoomLine`). Without a room to
/// enter, the event is refused with the server's code.
#[test]
fn ref_020a_room_events_are_the_placed_player_requests() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &placement_start(&near("guest", "Guest"), "")).unwrap();
    let mut own = Own::enter(&local);
    let error = own
        .fire(
            &local,
            Event::RoomJoin {
                from: "guest".into(),
                password: None,
            },
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("room_join from \"guest\": refused: "),
        "{error}"
    );
    own.send(cs_proto::ClientMessage::RoomCreate(cs_proto::RoomCreate {
        name: "Den".into(),
        limit: 4,
        password: String::new(),
    }));
    own.receives(&local, "RoomState", |message| match message {
        ServerMessage::RoomState(_) => Some(()),
        _ => None,
    });
    own.fire(
        &local,
        Event::RoomJoin {
            from: "guest".into(),
            password: None,
        },
    )
    .unwrap();
    let joined = own.receives(&local, "RoomEvent", |message| match message {
        ServerMessage::RoomEvent(event) => Some((event.kind, event.name.clone())),
        _ => None,
    });
    assert_eq!(
        joined,
        (cs_proto::RoomEventKind::Joined, Some("Guest".to_owned()))
    );
    own.fire(
        &local,
        Event::RoomChat {
            from: "guest".into(),
            text: "Hello there".into(),
        },
    )
    .unwrap();
    let line = own.receives(&local, "RoomLine", |message| match message {
        ServerMessage::RoomLine(line) => Some((line.from.clone(), line.text.clone())),
        _ => None,
    });
    assert_eq!(line, ("Guest".to_owned(), "Hello there".to_owned()));
    local.shutdown().unwrap();
}

/// The release of the NPC hook tests: zone 1 with the synthetic start point and the zone's own spawns of templates 1
/// (at [9, 8]) and 4 (at [8, 6]); templates 1 (an npc of type 7), 2 (a monster worth 20 experience), 3 (an npc of
/// type 9, which only makes the type known) and 4 (an npc giving quest 42); status layer 1; a short corpse time.
const NPC_HOOKS: [(&str, &str); 7] = [
    (
        "zones/synthetic.cszsrv",
        "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
         [[spawn]]\ntemplate = 1\nposition = [9.0, 0.0, 8.0]\nmove = 'stand'\nrespawn_mode = 'never'\n\
         [[spawn]]\ntemplate = 4\nposition = [8.0, 0.0, 6.0]\nmove = 'stand'\nrespawn_mode = 'never'\n",
    ),
    (
        "tables/npc_templates.toml",
        "[[row]]\nid = 1\nkind = 'npc'\ntype = 7\nname = 'npc.keeper'\n\
         [[row]]\nid = 2\nkind = 'monster'\nname = 'npc.quarry'\n\
         [[row]]\nid = 3\nkind = 'npc'\ntype = 9\nname = 'npc.marker'\n\
         [[row]]\nid = 4\nkind = 'npc'\nname = 'npc.sage'\n",
    ),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\nhp_max = 100\naggression = 'passive'\n\
         [[row]]\nid = 2\nhp_max = 50\nexperience = 20\naggression = 'passive'\n\
         [[row]]\nid = 3\nhp_max = 100\naggression = 'passive'\n\
         [[row]]\nid = 4\nhp_max = 100\naggression = 'peaceful'\ntalk = 'quests'\nquest_text = 'test.quest'\n",
    ),
    (
        "tables/statuses.toml",
        "[[row]]\nid = 3\nkey = 'synthetic_ailment'\nlayer = 1\n",
    ),
    (
        "tables/quests.toml",
        "[[row]]\nid = 91\ntitle = 'test.quest'\nauto_offer = 'start'\n\
         [[row]]\nid = 42\ntitle = 'test.quest'\ngiver = [{ template = 4 }]\n",
    ),
    (
        "tables/quest_steps.toml",
        "[[row]]\nquest = 91\nstep = 1\nvariant = 0\n[[row]]\nquest = 42\nstep = 1\nvariant = 0\ntext_offer = 'test.quest'\n",
    ),
    ("profile/npc.toml", "corpse_time = 0.25\n"),
];

fn hook_replay(root: &Path, start: &str) -> Result<Embedded> {
    replay_files(root, start, (None, "per_level"), &NPC_HOOKS)
}

/// A placement of `kind` and `template` at `ground`.
fn npc_at(id: &str, kind: PlacementKind, template: u32, ground: [f32; 2]) -> Placement {
    Placement {
        id: id.into(),
        kind,
        template: Some(template),
        ground: Some(ground),
        ..Default::default()
    }
}

impl Own {
    /// Fires `event` as the replay does, with the placed NPCs `npcs` beside the placed players.
    fn fire_with(
        &self,
        local: &Embedded,
        npcs: &mut BTreeMap<String, Placed>,
        event: Event,
    ) -> Result<Option<String>> {
        for (id, bot) in &local.players {
            npcs.entry(id.clone()).or_insert_with(|| Placed::player(bot));
        }
        local.fire(
            &event,
            EventContext {
                zone: 1,
                progress: (2, 0),
                heading: 0.0,
                own: self.entity,
                tick: 0,
                placed: npcs,
                index: 0,
            },
        )
    }

    /// Every message the character's client gets for `wait`.
    fn during(&mut self, local: &Embedded, wait: Duration) -> Vec<ServerMessage> {
        local.runtime.block_on(async {
            let deadline = tokio::time::Instant::now() + wait;
            let mut seen = Vec::new();
            while let Ok(message) = tokio::time::timeout_at(deadline, self.bot.recv()).await {
                seen.push(message.unwrap());
            }
            seen
        })
    }

    fn death(&mut self, local: &Embedded, npc: EntityId) -> Option<EntityId> {
        self.receives(local, "the NPC's Death", |message| match message {
            ServerMessage::Death(death) if death.id == npc => Some(death.killer),
            _ => None,
        })
    }
}

/// REF-020A: `die` of a placed NPC is the zone's own death path (`kill_npc_for_test`): the character's client gets the
/// NPC's `Death` with its killer, the character or a placed player, and a killer that is the character gains the kill's
/// experience. A second death of the dead NPC is refused, naming the event and placement. A setup whose `die` names an
/// NPC killer of an NPC is refused with that reason (Q-1749): the hook credits a character killer only.
#[test]
fn ref_020a_die_of_a_placed_npc_runs_the_zone_death_path() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        &temp.path().join("kill"),
        &placement_start(&near("hunter", "Hunter"), ""),
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let mut npcs = BTreeMap::new();
    for (id, ground) in [("quarry", [6.0, 4.0]), ("prey", [4.0, 6.0])] {
        let placed = local
            .spawn(
                &npc_at(id, PlacementKind::Monster, 2, ground),
                [5.0, 0.0, 5.0],
                0.0,
            )
            .unwrap();
        npcs.insert(id.to_owned(), placed);
    }
    let (quarry, prey) = (npcs["quarry"].id, npcs["prey"].id);
    let die = |entity: &str, killer: Option<&str>| Event::Die {
        killer: killer.map(Into::into),
        entity: Some(entity.into()),
        hp: None,
    };
    own.fire_with(&local, &mut npcs, die("quarry", Some("character")))
        .unwrap();
    assert_eq!(own.death(&local, quarry), Some(own.entity));
    let experience = own.receives(&local, "the kill's experience", |message| match message {
        ServerMessage::SelfStats(stats) if stats.experience != 0 => Some(stats.experience),
        _ => None,
    });
    assert_eq!(experience, 20);
    own.fire_with(&local, &mut npcs, die("prey", Some("hunter")))
        .unwrap();
    let hunter = local.players["hunter"].enter.entity;
    assert_eq!(own.death(&local, prey), Some(hunter));
    let error = own
        .fire_with(&local, &mut npcs, die("quarry", None))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("die of \"quarry\": the NPC is not alive in the replay zone"),
        "{error}"
    );
    local.shutdown().unwrap();

    let error = hook_replay(
        &temp.path().join("npc-killer"),
        &placement_start(
            "[[session.start.placements]]\nid = 'quarry'\nkind = 'monster'\ntemplate = 2\nground = [6, 4]\n\
             [[session.start.placements]]\nid = 'prey'\nkind = 'monster'\ntemplate = 2\nground = [4, 6]\n",
            "[[session.start.server_events]]\nt = 1\nevent = 'die'\nentity = 'prey'\nkiller = 'quarry'\n",
        ),
    )
    .err()
    .unwrap();
    assert!(error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(
        error.to_string(),
        "prerequisite missing: die of \"prey\" by \"quarry\" needs an NPC killer hook: the NPC death hook credits a \
         character killer only (Q-1749)"
    );
}

/// Q-2343 (REF-020A, TST-052): `despawn` of a placed monster takes it out of the world without a death: the
/// character's client gets its `EntityDespawn` as one that left, and no `Death`. A second despawn is refused, naming the
/// event and placement.
#[test]
fn tst_050_q2343_despawn_of_a_placed_monster_leaves_without_a_death() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'quarry'\nkind = 'monster'\ntemplate = 2\nground = [6, 4]\n",
            "",
        ),
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let mut npcs = BTreeMap::new();
    let placed = local
        .spawn(
            &npc_at("quarry", PlacementKind::Monster, 2, [6.0, 4.0]),
            [5.0, 0.0, 5.0],
            0.0,
        )
        .unwrap();
    let quarry = placed.id;
    npcs.insert("quarry".to_owned(), placed);
    let despawn = || Event::Despawn {
        entity: "quarry".into(),
    };
    own.fire_with(&local, &mut npcs, despawn()).unwrap();
    let gone = own.receives(&local, "the monster leaving", |message| match message {
        ServerMessage::EntityDespawn(despawn) if despawn.id == quarry => Some(Ok(despawn.reason)),
        ServerMessage::Death(death) if death.id == quarry => Some(Err(death.killer)),
        _ => None,
    });
    assert_eq!(gone, Ok(cs_proto::EntityDespawnReason::Left));
    let error = own
        .fire_with(&local, &mut npcs, despawn())
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("despawn of \"quarry\": the monster is not alive in the replay zone"),
        "{error}"
    );
    local.shutdown().unwrap();
}

/// REF-020A: a `dead` placement is a corpse that stays: the replay spawns it held (or binds the zone's own spawn) and
/// kills it with no killer (`kill_corpse`), so the character's client gets its `Death`, and the corpse outlasts the
/// profile's corpse time until it is released.
#[test]
fn ref_020a_dead_placement_is_a_corpse_that_stays() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'corpse'\nkind = 'monster'\ntemplate = 2\nground = [6, 4]\ndead = true\n\
             [[session.start.placements]]\nid = 'keeper'\nkind = 'npc'\ntemplate = 1\ndead = true\n",
            "",
        ),
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let mut corpse = npc_at("corpse", PlacementKind::Monster, 2, [6.0, 4.0]);
    corpse.dead = true;
    let corpse = local.spawn(&corpse, [5.0, 0.0, 5.0], 0.0).unwrap();
    let in_zone = Some((1, [5.0, 0.0, 5.0]));
    assert_eq!(local.kill_corpse("corpse", &corpse, in_zone).unwrap(), None);
    let corpse = corpse.id;
    assert_eq!(own.death(&local, corpse), None);
    let keeper = Placement {
        dead: true,
        ..keeper_placement()
    };
    let keeper = local.spawn(&keeper, [5.0, 0.0, 5.0], 0.0).unwrap();
    assert_eq!(local.kill_corpse("keeper", &keeper, in_zone).unwrap(), None);
    let keeper = keeper.id;
    assert_eq!(own.death(&local, keeper), None);
    // The corpse time (0.25 s) passes four times over.
    let seen = own.during(&local, Duration::from_secs(1));
    assert!(
        !seen.iter().any(
            |message| matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == corpse || despawn.id == keeper)
        ),
        "{seen:?}"
    );
    let (_, zone) = local.replay.unwrap();
    local
        .runtime
        .block_on(local.server.release_npc_for_test(local.world, zone, corpse))
        .unwrap();
    own.receives(&local, "the released corpse's despawn", |message| match message {
        ServerMessage::EntityDespawn(despawn) if despawn.id == corpse => Some(()),
        _ => None,
    });
    local.shutdown().unwrap();
}

/// REF-020A (Q-1764): a `dead` placement is spawned alive and held, so it outlives the profile's corpse time until the
/// replay kills it at its kill time (`kill_corpse`): the character's client gets no `Death` until then, and gets it
/// after. A second kill is refused naming the placement; a character outside the replay zone does not wait for it.
#[test]
fn q1764_dead_placement_is_alive_until_its_kill() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'corpse'\nkind = 'monster'\ntemplate = 2\nground = [6, 4]\ndead = true\n\
             [[session.start.placements]]\nid = 'other'\nkind = 'monster'\ntemplate = 2\nground = [4, 6]\ndead = true\n",
            "",
        ),
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let mut corpse = npc_at("corpse", PlacementKind::Monster, 2, [6.0, 4.0]);
    corpse.dead = true;
    let corpse = local.spawn(&corpse, [5.0, 0.0, 5.0], 0.0).unwrap();
    // The corpse time (0.25 s) passes four times over with the NPC alive.
    let seen = own.during(&local, Duration::from_secs(1));
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::Death(death) if death.id == corpse.id
        ) || matches!(
            message,
            ServerMessage::EntityDespawn(despawn) if despawn.id == corpse.id
        )),
        "{seen:?}"
    );
    assert_eq!(
        local
            .kill_corpse("corpse", &corpse, Some((1, [5.0, 0.0, 5.0])))
            .unwrap(),
        None
    );
    assert_eq!(own.death(&local, corpse.id), None);
    let error = local
        .kill_corpse("corpse", &corpse, Some((1, [5.0, 0.0, 5.0])))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("placement \"corpse\": the corpse: the NPC is not alive in the replay zone"),
        "{error}"
    );
    let mut other = npc_at("other", PlacementKind::Monster, 2, [4.0, 6.0]);
    other.dead = true;
    let other = local.spawn(&other, [5.0, 0.0, 5.0], 0.0).unwrap();
    let note = "placement \"other\": its corpse lies beyond the character's view range, so the replay does not wait \
                for it";
    assert_eq!(
        local
            .kill_corpse("other", &other, Some((2, [5.0, 0.0, 5.0])))
            .unwrap()
            .as_deref(),
        Some(note)
    );
    local.shutdown().unwrap();
}

/// REF-020A (Q-1749): the replay waits for a `dead` placement's corpse only within the character's view range, the
/// server's interest area (WLD-002: regions of `interest.region_size` m within `interest.radius` of the character's);
/// a corpse beyond it is noted instead.
#[test]
fn ref_020a_corpse_beyond_the_view_range_is_noted_not_waited_for() {
    let temp = tempfile::tempdir().unwrap();
    let corpse = |x: f32| Placed {
        id: 9,
        position: [x, 0.0, 5.0],
        heading: 0.0,
        seq: 0,
    };
    let note = "placement \"corpse\": its corpse lies beyond the character's view range, so the replay does not wait \
                for it";
    // The defaults: 48 m regions, one region around the character's (region 0 at x = 5).
    let local = hook_replay(&temp.path().join("default"), &placement_start("", "")).unwrap();
    for (x, seen) in [(-48.0, true), (95.9, true), (-48.1, false), (96.0, false)] {
        assert_eq!(
            local.corpse_out_of_view("corpse", [5.0, 0.0, 5.0], &corpse(x)),
            (!seen).then(|| note.to_owned()),
            "x = {x}"
        );
    }
    local.shutdown().unwrap();
    // The release's own interest area: 16 m regions, two around the character's.
    let local = replay_files(
        &temp.path().join("narrow"),
        &placement_start("", ""),
        (None, "per_level"),
        &[("profile/interest.toml", "region_size = 16.0\nradius = 2\n")],
    )
    .unwrap();
    for (x, seen) in [
        (-32.0, true),
        (47.9, true),
        (-32.1, false),
        (48.0, false),
        (95.9, false),
    ] {
        assert_eq!(
            local.corpse_out_of_view("corpse", [5.0, 0.0, 5.0], &corpse(x)),
            (!seen).then(|| note.to_owned()),
            "x = {x}"
        );
    }
    local.shutdown().unwrap();
}

/// REF-020A (Q-1749, Q-1751): a placement's `type` spawns the NPC with that type (`spawn_npc_typed_for_test`), any
/// type, one no template of the release has included, and the character's client gets it as the spawn's
/// `npc_type`. The server and the client see the same type, so the report notes nothing about it.
#[test]
fn ref_020a_placement_type_spawns_with_the_server_npc_type() {
    let temp = tempfile::tempdir().unwrap();
    let typed = |id: &str, kind: u16| {
        format!(
            "[[session.start.placements]]\nid = '{id}'\nkind = 'npc'\ntemplate = 1\ntype = {kind}\nground = [6, 4]\n"
        )
    };
    let local = hook_replay(
        &temp.path().join("typed"),
        &placement_start(&format!("{}{}", typed("marked", 9), typed("own", 7)), ""),
    )
    .unwrap();
    assert!(
        !local.notes.iter().any(|note| note.contains("NPC type")),
        "{:?}",
        local.notes
    );
    let mut own = Own::enter(&local);
    let mut placement = npc_at("marked", PlacementKind::Npc, 1, [6.0, 4.0]);
    // Type 9 is template 3's; no template has type 8; type 7 is template 1's own, which the spawn leaves out.
    for (kind, sent) in [(9, Some(9)), (8, Some(8)), (7, None)] {
        placement.npc_type = Some(kind);
        let id = local.spawn(&placement, [5.0, 0.0, 5.0], 0.0).unwrap().id;
        let seen = own.receives(&local, "the typed NPC's EntitySpawn", |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.id == id => Some(spawn.npc_type),
            _ => None,
        });
        assert_eq!(seen, sent, "type {kind}");
    }
    local.shutdown().unwrap();
}

/// REF-020A (Q-1749): a `type` on the zone's own spawn (a placement without a position) adopts that NPC with the type
/// (`adopt_zone_npc_typed_for_test`): the character's client, which already has the NPC with its template's type,
/// gets its `EntitySpawn` again with the placement's `npc_type`.
#[test]
fn ref_020a_typed_zone_spawn_reaches_the_client_with_its_npc_type() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'keeper'\nkind = 'npc'\ntemplate = 1\ntype = 9\n",
            "",
        ),
    )
    .unwrap();
    let (_, zone) = local.replay.unwrap();
    let (spawned, position) = local
        .runtime
        .block_on(zone_spawn(&local.server, local.world, zone, 1))
        .unwrap();
    let (bot, enter, entry) = local.runtime.block_on(login_own(&local));
    let mut own = Own {
        bot,
        entity: enter.entity,
    };
    let first = entry.entities.iter().find(|spawn| spawn.id == spawned).unwrap();
    assert_eq!(first.npc_type, None);
    let placed = local
        .spawn(
            &Placement {
                npc_type: Some(9),
                ..keeper_placement()
            },
            [5.0, 0.0, 5.0],
            0.0,
        )
        .unwrap();
    assert_eq!((placed.id, placed.position), (spawned, position));
    let typed = own.receives(&local, "the adopted NPC's EntitySpawn", |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == spawned => Some(spawn.npc_type),
        _ => None,
    });
    assert_eq!(typed, Some(9));
    local.shutdown().unwrap();
}

/// REF-020A (Q-1819, WAR-007): a placement's `feature` beside a `type` no template of the release has (167) reaches the
/// server after the type, so the character's `Interact` on the NPC (its right click) gets the war board instead of
/// the NPC's own talk action, for a new spawn and for the zone's own spawn alike. Without the feature the NPC keeps
/// its own routing (Q-1751).
#[test]
fn q1819_placement_feature_reaches_the_server_and_the_npc_opens_the_board() {
    let fields = |extra: &str| format!("kind = 'npc'\ntemplate = 1\ntype = 167\n{extra}");
    let entries = [
        fields("id = 'plain'\nground = [6, 4]\n"),
        fields("id = 'board'\nfeature = 'board'\nground = [4, 6]\n"),
        // The zone's own spawn of template 1, adopted with the type and the feature.
        fields("id = 'keeper'\nfeature = 'board'\n"),
    ];
    let start: String = entries
        .iter()
        .map(|entry| format!("[[session.start.placements]]\n{entry}"))
        .collect();
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(temp.path(), &placement_start(&start, "")).unwrap();
    let mut own = Own::enter(&local);
    let placed = |entry: &str| {
        let placement: Placement = toml::from_str(entry).unwrap();
        placement.validate().unwrap();
        local.spawn(&placement, [5.0, 0.0, 5.0], 0.0).unwrap().id
    };
    let [plain, board, keeper] = entries.map(|entry| placed(&entry));
    let reply = |own: &mut Own, npc: EntityId| {
        own.send(cs_proto::ClientMessage::Interact(cs_proto::Interact {
            target: npc,
        }));
        own.receives(&local, "the NPC's reply to Interact", |message| match message {
            ServerMessage::Board(board) if board.npc == npc => Some("board"),
            ServerMessage::EntityAction(action) if action.id == npc => Some("talk"),
            _ => None,
        })
    };
    assert_eq!(reply(&mut own, plain), "talk");
    assert_eq!(reply(&mut own, board), "board");
    assert_eq!(reply(&mut own, keeper), "board");
    local.shutdown().unwrap();
}

/// REF-020A (Q-1940): a placement's `service` beside a `type` no template of the release has (162) reaches the server
/// after the type, so the character's `Interact` on the NPC (its own talk is `auto` with nothing to open) opens that
/// service, the release's `item_services` row of that key, for a new spawn and for the zone's own spawn alike. Without
/// the service the NPC keeps its own talk. A service key the release lacks is refused before the replay logs in,
/// naming the placement.
#[test]
fn q1940_placement_service_reaches_the_server_and_the_npc_opens_it() {
    let files: Vec<_> = NPC_HOOKS
        .into_iter()
        .chain([(
            "tables/item_services.toml",
            "[[row]]\nid = 3\nkey = 'test_other'\n[[row]]\nid = 5\nkey = 'test_exchange'\n",
        )])
        .collect();
    let fields = |extra: &str| format!("kind = 'npc'\ntemplate = 1\ntype = 162\n{extra}");
    let entries = [
        fields("id = 'plain'\nground = [6, 4]\n"),
        fields("id = 'exchange'\nservice = 'test_exchange'\nground = [4, 6]\n"),
        // The zone's own spawn of template 1, adopted with the type and the service.
        fields("id = 'keeper'\nservice = 'test_exchange'\n"),
    ];
    let start: String = entries
        .iter()
        .map(|entry| format!("[[session.start.placements]]\n{entry}"))
        .collect();
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &placement_start(&start, ""),
        (None, "per_level"),
        &files,
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let placed = |entry: &str| {
        let placement: Placement = toml::from_str(entry).unwrap();
        placement.validate().unwrap();
        local.spawn(&placement, [5.0, 0.0, 5.0], 0.0).unwrap().id
    };
    let [plain, exchange, keeper] = entries.map(|entry| placed(&entry));
    let reply = |own: &mut Own, npc: EntityId| {
        own.send(cs_proto::ClientMessage::Interact(cs_proto::Interact {
            target: npc,
        }));
        own.receives(&local, "the NPC's reply to Interact", |message| match message {
            ServerMessage::ServiceOpen(open) if open.npc == npc => Some(Some(open.service)),
            ServerMessage::EntityAction(action) if action.id == npc => Some(None),
            _ => None,
        })
    };
    assert_eq!(reply(&mut own, plain), None);
    assert_eq!(reply(&mut own, exchange), Some(5));
    assert_eq!(reply(&mut own, keeper), Some(5));
    local.shutdown().unwrap();

    let missing = placement_start(
        &format!(
            "[[session.start.placements]]\n{}",
            fields("id = 'lost'\nservice = 'test_missing'\nground = [4, 6]\n")
        ),
        "",
    );
    let temp = tempfile::tempdir().unwrap();
    let error = replay_files(temp.path(), &missing, (None, "per_level"), &files)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("placement \"lost\": the release has no service \"test_missing\" (Q-1940)"),
        "{error}"
    );
}

/// REF-020A (Q-1749 (3), (4)): `party_status` may name the character without a party, which gets its own
/// `StatusUpdate`; a `party_status` that changes nothing (the layer already in that state) sends nothing, and the
/// event returns the note the replay reports instead of waiting for a message.
#[test]
fn ref_020a_party_status_that_changes_nothing_is_skipped_with_a_note() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(temp.path(), &placement_start("", "")).unwrap();
    let mut own = Own::enter(&local);
    let status = |value: i64| Event::PartyStatus {
        member: "character".into(),
        kind: 1,
        value,
    };
    assert_eq!(own.fire(&local, status(1)).unwrap(), None);
    let set = own.receives(&local, "the character's StatusUpdate", |message| match message {
        ServerMessage::StatusUpdate(update) if !update.set.is_empty() => {
            Some(update.set.iter().map(|entry| entry.status).collect::<Vec<_>>())
        }
        _ => None,
    });
    assert_eq!(set, [3]);
    let skipped = |state: &str| {
        format!(
            "party_status 1 of \"character\": the layer is already {state}, so the event changes nothing and is \
             skipped"
        )
    };
    assert_eq!(own.fire(&local, status(2)).unwrap(), Some(skipped("on")));
    assert_eq!(own.fire(&local, status(0)).unwrap(), None);
    assert_eq!(own.fire(&local, status(0)).unwrap(), Some(skipped("off")));
    local.shutdown().unwrap();
}

/// REF-020A, SKS-070, NQS-065: `party_status` turns a party member's status layer on (`value` nonzero) or off
/// (`set_party_status_for_test`): for a placed member the character's client gets its `PartyStatus`, and for the
/// character its own `StatusUpdate`. A placed player outside the party and a layer no status has are refused,
/// naming the event and the member.
#[test]
fn ref_020a_party_status_turns_the_member_layer_on_and_off() {
    let temp = tempfile::tempdir().unwrap();
    let start = placement_start(
        &format!(
            "[session.start.party]\nsize = 2\n{}party = true\n{}",
            near("ally", "Ally"),
            near("stranger", "Stranger")
        ),
        "",
    );
    let local = hook_replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    let ally = local.players["ally"].character;
    own.send(cs_proto::ClientMessage::PartyInvite(cs_proto::PartyInvite {
        name: "Ally".into(),
    }));
    own.receives(&local, "the ally's PartyMember", |message| match message {
        ServerMessage::PartyMember(joined) if joined.member.id == ally.0 => Some(()),
        _ => None,
    });
    let status = |member: &str, kind: u16, value: i64| Event::PartyStatus {
        member: member.into(),
        kind,
        value,
    };
    for (value, on) in [(3, true), (0, false)] {
        own.fire(&local, status("ally", 1, value)).unwrap();
        let seen = own.receives(&local, "PartyStatus", |message| match message {
            ServerMessage::PartyStatus(status) => Some((status.member, status.kind, status.on)),
            _ => None,
        });
        assert_eq!(seen, (ally.0, 1, on));
    }
    own.fire(&local, status("character", 1, 1)).unwrap();
    let set = own.receives(&local, "the character's StatusUpdate", |message| match message {
        ServerMessage::StatusUpdate(update) if !update.set.is_empty() => {
            Some(update.set.iter().map(|entry| entry.status).collect::<Vec<_>>())
        }
        _ => None,
    });
    assert_eq!(set, [3]);
    for (event, expected) in [
        (
            status("stranger", 1, 1),
            "party_status 1 of \"stranger\": the placement is not in the character's party",
        ),
        (
            status("ally", 2, 1),
            "party_status 2 of \"ally\": the server refused it (",
        ),
    ] {
        let error = own.fire(&local, event).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{error}");
    }
    local.shutdown().unwrap();
}

/// A `quest_menu` of `greeting` at `npc` without a setup text or portrait.
fn quest_menu(greeting: u32, npc: u32) -> Event {
    Event::QuestMenu {
        greeting,
        npc,
        text: None,
        portrait: None,
    }
}

/// REF-020A, NQS-005: `quest_menu` sends the character a quest list (`quest_menu_for_test`): with `npc` 0 the list for
/// no particular NPC, one entry per giver entry, addressed to no NPC, with the greeting's text only (Q-1760, Q-1828); with an
/// NPC template (Q-1750: engine template ids) that NPC's own list at the first live placement of it, else at the
/// zone's own spawn of it, also once that placement died (Q-1749). A template with no live NPC is refused, naming the
/// event.
#[test]
fn ref_020a_quest_menu_sends_the_greeting_quest_list() {
    let temp = tempfile::tempdir().unwrap();
    let sage = "[[session.start.placements]]\nid = 'sage'\nkind = 'npc'\ntemplate = 4\nground = [6, 4]\nhold = true\n";
    let local = hook_replay(temp.path(), &placement_start(sage, "")).unwrap();
    let mut own = Own::enter(&local);
    let (_, zone) = local.replay.unwrap();
    let (spawned, _) = local
        .runtime
        .block_on(zone_spawn(&local.server, local.world, zone, 4))
        .unwrap();
    let menu = |npc: u32| quest_menu(4, npc);
    // The list, or at an NPC with one quest and no more, that quest's dialogue; with its NPC.
    let opened = |own: &mut Own| {
        own.receives(&local, "the quest list", |message| match message {
            ServerMessage::NpcQuestList(list) => Some((
                list.npc,
                list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
            )),
            ServerMessage::NpcDialog(dialogue) => Some((dialogue.npc.unwrap_or_default(), vec![42])),
            _ => None,
        })
    };
    own.fire(&local, menu(0)).unwrap();
    assert_eq!(opened(&mut own), (0, vec![42]));
    // No placement of template 4 is placed yet: the zone's own spawn.
    let mut npcs = BTreeMap::new();
    own.fire_with(&local, &mut npcs, menu(4)).unwrap();
    assert_eq!(opened(&mut own), (spawned, vec![42]));
    let placed = local
        .spawn(
            &Placement {
                hold: true,
                ..npc_at("sage", PlacementKind::Npc, 4, [6.0, 4.0])
            },
            [5.0, 0.0, 5.0],
            0.0,
        )
        .unwrap();
    let sage = placed.id;
    npcs.insert("sage".into(), placed);
    own.fire_with(&local, &mut npcs, menu(4)).unwrap();
    assert_eq!(opened(&mut own), (sage, vec![42]));
    // Q-1749: a placement that died is not live; the zone's own spawn is again the NPC.
    own.fire_with(
        &local,
        &mut npcs,
        Event::Die {
            killer: None,
            entity: Some("sage".into()),
            hp: None,
        },
    )
    .unwrap();
    own.fire_with(&local, &mut npcs, menu(4)).unwrap();
    assert_eq!(opened(&mut own), (spawned, vec![42]));
    // Q-1760, Q-1828: a greeting that gives no quest itself still opens the NPC-less list of every giver entry's
    // quests, at no NPC, with no title and no `more`.
    own.fire_with(&local, &mut npcs, quest_menu(1, 0)).unwrap();
    let helper = own.receives(&local, "the quest helper's list", |message| match message {
        ServerMessage::NpcQuestList(list) => Some((
            list.npc,
            list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
            list.title.is_none(),
            list.more,
        )),
        _ => None,
    });
    assert_eq!(helper, (0, vec![42], true, false));
    let error = own.fire_with(&local, &mut npcs, menu(3)).unwrap_err().to_string();
    assert!(
        error.starts_with(
            "quest_menu (greeting 4, NPC 3): no live NPC of template 3 is placed or spawned in the character's zone"
        ),
        "{error}"
    );
    local.shutdown().unwrap();
}

/// REF-020A (Q-1760, Q-1828): a `quest_menu` with `npc` 0 whose list would be empty (the only giver's quest needs
/// level 50) is refused, naming the event.
#[test]
fn q_1760_quest_menu_without_an_npc_is_refused_with_no_relevant_quest() {
    let temp = tempfile::tempdir().unwrap();
    let mut files = NPC_HOOKS;
    files[4] = (
        "tables/quests.toml",
        "[[row]]\nid = 91\ntitle = 'test.quest'\nauto_offer = 'start'\n\
         [[row]]\nid = 42\ntitle = 'test.quest'\ngiver = [{ template = 4 }]\nlevel_min = 50\n",
    );
    let local = replay_files(temp.path(), &placement_start("", ""), (None, "per_level"), &files).unwrap();
    let own = Own::enter(&local);
    let mut npcs = BTreeMap::new();
    let error = own
        .fire_with(&local, &mut npcs, quest_menu(4, 0))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("quest_menu (greeting 4, NPC 0): the server refused it ("),
        "{error}"
    );
    local.shutdown().unwrap();
}

/// REF-020A (Q-1828): a `quest_menu`'s `text` is the NPC-less list's text in place of the greeting's `quest_text`
/// (`test.quest` here); without it the greeting's is sent.
#[test]
fn q_1828_quest_menu_text_replaces_the_greeting_text_of_the_npcless_list() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(temp.path(), &placement_start("", "")).unwrap();
    let mut own = Own::enter(&local);
    let mut npcs = BTreeMap::new();
    for (text, expected) in [(Some("test.setup"), "test.setup"), (None, "test.quest")] {
        let event = Event::QuestMenu {
            greeting: 4,
            npc: 0,
            text: text.map(str::to_owned),
            portrait: Some(3),
        };
        own.fire_with(&local, &mut npcs, event).unwrap();
        let list = own.receives(&local, "the NPC-less list", |message| match message {
            ServerMessage::NpcQuestList(list) => Some((list.npc, list.text.clone())),
            _ => None,
        });
        assert_eq!(list, (0, expected.to_owned()), "{text:?}");
    }
    local.shutdown().unwrap();
}

/// REF-020A (Q-1828): a `quest_menu`'s `text` must be a string key of the release and its `portrait` a row of its
/// `portraits` table; one the release lacks is refused before the replay logs in, naming the event. Known ones start.
#[test]
fn q_1828_quest_menu_text_or_portrait_the_release_lacks_is_refused() {
    let table = strings::parse_source("en", "test", b"\"test.setup\" = 'Pick one'\n").unwrap();
    let names = (
        strings::asset_path("en", "test").unwrap(),
        strings::write(&table).unwrap(),
    );
    let mut files = NPC_HOOKS.to_vec();
    files.push(("tables/portraits.toml", "[[row]]\nid = 3\n"));
    let menu = |extra: &str| {
        placement_start(
            "",
            &format!(
                "[[session.start.server_events]]\nt = 1\nevent = 'quest_menu'\ngreeting = 4\nnpc = 0\n{extra}"
            ),
        )
    };
    for (extra, refused) in [
        (
            "text = 'test.unknown'\nportrait = 3\n",
            Some("quest_menu (greeting 4, NPC 0): the release has no text \"test.unknown\""),
        ),
        (
            "text = 'test.setup'\nportrait = 4\n",
            Some("quest_menu (greeting 4, NPC 0): the release has no portrait 4"),
        ),
        ("text = 'test.setup'\nportrait = 3\n", None),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let release = release_roles(
            &temp.path().join("content"),
            (None, "per_level"),
            &files,
            &[(&names.0, &names.1)],
            &BTreeMap::from([("tables/portraits.cstbl", cs_pack_core::Role::Client)]),
        );
        match (replay_release(temp.path(), &menu(extra), &release), refused) {
            (Err(error), Some(refused)) => assert_eq!(error.to_string(), refused),
            (Ok(local), None) => local.shutdown().unwrap(),
            (result, refused) => panic!(
                "{extra}: {:?} for {refused:?}",
                result.err().map(|e| e.to_string())
            ),
        }
    }
}

/// REF-020A (Q-1750): a `quest_menu`'s `greeting` and nonzero `npc` are engine NPC template ids, as a placement's
/// `template`; one the release has no template for is refused, naming the template.
#[test]
fn q_1750_quest_menu_template_the_release_lacks_is_refused_naming_it() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(temp.path(), &placement_start("", "")).unwrap();
    let own = Own::enter(&local);
    let mut npcs = BTreeMap::new();
    for (greeting, npc, expected) in [
        (
            5,
            0,
            "quest_menu (greeting 5, NPC 0): the release has no NPC template 5",
        ),
        (
            4,
            5,
            "quest_menu (greeting 4, NPC 5): the release has no NPC template 5",
        ),
    ] {
        let error = own
            .fire_with(&local, &mut npcs, quest_menu(greeting, npc))
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
    }
    local.shutdown().unwrap();
}

fn select_window(kind: u16) -> Event {
    Event::SelectWindow {
        kind: Some(WindowKind::Number(kind)),
        magic: None,
    }
}

fn disguise(magic: u32) -> Event {
    Event::SelectWindow {
        kind: Some(WindowKind::Name("disguise".into())),
        magic: Some(magic),
    }
}

/// The `ItemResult` code the character's client gets for its request `seq`.
fn item_code(own: &mut Own, local: &Embedded, seq: u16) -> cs_proto::ItemCode {
    own.receives(local, "the request's ItemResult", |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result.code),
        _ => None,
    })
}

/// REF-020A: `select_window` kind 11 sends the character the preview's `FeatureOpen` at its first tab with no NPC
/// (MAP-854, IXC-020), and `show_icon` the item's showcase with no durability (the item's maximum), the profile's
/// `showcase.delay` and no text (IXS-020, IXC-030). A `show_icon` of an item the release lacks is refused, naming the
/// item; a kind with no mapping is refused as a missing feature, naming its kind. Q-2187: the windows the server
/// opens through its own openings are missing prerequisites where the release refuses them: no `familiar` service
/// (kind 9), the fortune off (kind 16), a skill without a choice list (`disguise`).
#[test]
fn ref_020a_select_window_and_show_icon_send_the_item_extra_windows() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &placement_start("", ""),
        (None, "per_level"),
        &[("profile/item_extras.toml", "[showcase]\ndelay = 4.0\n")],
    )
    .unwrap();
    let mut own = Own::enter(&local);
    assert_eq!(own.fire(&local, select_window(11)).unwrap(), None);
    let opened = own.receives(&local, "the preview", |message| match message {
        ServerMessage::FeatureOpen(open) => Some((open.window, open.npc, open.arg)),
        _ => None,
    });
    assert_eq!(opened, (cs_proto::FeatureWindow::Preview, None, 0));
    assert_eq!(own.fire(&local, Event::ShowIcon { item: 1001 }).unwrap(), None);
    let shown = own.receives(&local, "the showcase", |message| match message {
        ServerMessage::ItemShowcase(showcase) => Some(showcase.clone()),
        _ => None,
    });
    assert_eq!(
        (shown.item, shown.durability, shown.delay, shown.text),
        (1001, None, 4.0, None)
    );
    let error = own
        .fire(&local, Event::ShowIcon { item: 999 })
        .unwrap_err()
        .to_string();
    assert_eq!(error, "show_icon names item 999, which the release lacks");
    for (event, reason) in [
        (
            select_window(3),
            "select_window kind 3 has no engine window mapping",
        ),
        (
            select_window(9),
            "select_window kind 9 (the familiar service, MAP-755): the release has no \"familiar\" service",
        ),
        (
            select_window(16),
            "select_window kind 16 (the fortune): the server refused it (item operation failed (Unavailable))",
        ),
        (
            disguise(200),
            "select_window disguise (magic 200): the server refused it (the skill has no choice list)",
        ),
    ] {
        let error = own.fire(&local, event).unwrap_err().to_string();
        assert_eq!(error, format!("prerequisite missing: {reason}"));
    }
    local.shutdown().unwrap();
}

/// A release with the fortune on (four cards), skill 601 whose `choice` effect opens form list 4 (rows 1 and 2 at
/// level 99, row 3 on list 5), skill 602 with no choice effect, and the `familiar` service (id 6), which no NPC
/// offers.
const SESSION_WINDOWS: [(&str, &str); 5] = [
    (
        "profile/item_extras.toml",
        "[fortune]\nenabled = true\ncards = 4\n",
    ),
    (
        "tables/skills.toml",
        "[[row]]\nid = 601\nname = 'test.quest'\naim = 'self'\naffects = 'self'\n\
         [[row]]\nid = 602\nname = 'test.quest'\naim = 'self'\naffects = 'self'\n",
    ),
    (
        "tables/skill_effects.toml",
        "[[row]]\nskill = 601\norder = 0\nkind = 'choice'\nchoice_list = 4\n\
         [[row]]\nskill = 602\norder = 0\nkind = 'spell'\namount = 1\n",
    ),
    (
        "tables/form_choices.toml",
        "[[row]]\nid = 1\nlist = 4\nname = 'test.quest'\ngroup = 99\nskill = 602\n\
         [[row]]\nid = 2\nlist = 4\nname = 'test.quest'\ngroup = 99\nskill = 602\n\
         [[row]]\nid = 3\nlist = 5\nname = 'test.quest'\ngroup = 99\nskill = 602\n",
    ),
    ("tables/item_services.toml", "[[row]]\nid = 6\nkey = 'familiar'\n"),
];

/// Q-2187 (REF-020A): `select_window` kind 16 opens the fortune through the server's own opening (IXS-011): the
/// character gets `FortuneOpen` with no NPC and the profile's cards, and the server holds its token, so a draw on it
/// is answered (a pick past the cards `not_allowed`) where one on another token is `stale`. `disguise` with a skill's
/// ID opens that skill's form chooser (IXS-002): `FormChoiceOpen` of its choice list with the server's rows, whose
/// `FormChoose` is answered (a row above the level `requirements`), not `stale`. A skill without a choice list, and a
/// kind 9 no NPC offers, are missing prerequisites with their reasons.
#[test]
fn ref_020a_select_window_opens_the_fortune_and_form_choice_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &placement_start("", ""),
        (None, "per_level"),
        &SESSION_WINDOWS,
    )
    .unwrap();
    let mut own = Own::enter(&local);
    assert_eq!(own.fire(&local, select_window(16)).unwrap(), None);
    let fortune = own.receives(&local, "the fortune", |message| match message {
        ServerMessage::FortuneOpen(open) => Some(open.clone()),
        _ => None,
    });
    assert_eq!((fortune.npc, fortune.cards), (None, 4));
    for (seq, token, pick, code) in [
        (1, fortune.token + 1, 0, cs_proto::ItemCode::Stale),
        (2, fortune.token, 4, cs_proto::ItemCode::NotAllowed),
    ] {
        own.send(cs_proto::ClientMessage::FortuneDraw(cs_proto::FortuneDraw {
            seq,
            token,
            pick,
        }));
        assert_eq!(item_code(&mut own, &local, seq), code, "draw {seq}");
    }
    assert_eq!(own.fire(&local, disguise(601)).unwrap(), None);
    let form = own.receives(&local, "the form chooser", |message| match message {
        ServerMessage::FormChoiceOpen(open) => Some(open.clone()),
        _ => None,
    });
    assert_eq!((form.list, form.skill, form.rows.clone()), (4, 601, vec![1, 2]));
    for (seq, token, code) in [
        (3, form.token + 1, cs_proto::ItemCode::Stale),
        (4, form.token, cs_proto::ItemCode::Requirements),
    ] {
        own.send(cs_proto::ClientMessage::FormChoose(cs_proto::FormChoose {
            seq,
            token,
            row: 1,
        }));
        assert_eq!(item_code(&mut own, &local, seq), code, "choice {seq}");
    }
    for (event, reason) in [
        (
            disguise(602),
            "select_window disguise (magic 602): the server refused it (the skill has no choice list)",
        ),
        (
            select_window(9),
            "select_window kind 9 (the familiar service, MAP-755): no live NPC offering the \"familiar\" service \
             is placed or spawned in the character's zone",
        ),
    ] {
        let error = own.fire(&local, event).unwrap_err().to_string();
        assert_eq!(error, format!("prerequisite missing: {reason}"));
    }
    local.shutdown().unwrap();
}

/// Q-2187 (REF-020A, MAP-755): `select_window` kind 9 opens the release's `familiar` service through the server's
/// own opening at an NPC: `ServiceOpen` naming the first live placement whose routing gives it that service (here a
/// `type` no template has, with `service = 'familiar'`, Q-1940), else the zone's own spawn of a template whose
/// `service` it is, also once that placement died, as a `quest_menu` finds its NPC; and at a placement out of the
/// service's range, since the recorded message opens the window wherever the character stands (ISV-082).
#[test]
fn ref_020a_select_window_familiar_service_opens_at_the_offering_npc() {
    let mut files = NPC_HOOKS.to_vec();
    files[2] = (
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\nhp_max = 100\naggression = 'passive'\nservice = 6\n\
         [[row]]\nid = 2\nhp_max = 50\nexperience = 20\naggression = 'passive'\n\
         [[row]]\nid = 3\nhp_max = 100\naggression = 'passive'\n\
         [[row]]\nid = 4\nhp_max = 100\naggression = 'peaceful'\ntalk = 'quests'\nquest_text = 'test.quest'\n",
    );
    files.push((
        "tables/item_services.toml",
        "[[row]]\nid = 3\nkey = 'test_other'\n[[row]]\nid = 6\nkey = 'familiar'\n",
    ));
    let tamer_row =
        "kind = 'npc'\ntemplate = 4\ntype = 162\nservice = 'familiar'\nground = [6, 4]\nhold = true\n";
    let tamer = tamer_row;
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &placement_start(
            &format!("[[session.start.placements]]\nid = 'tamer'\n{tamer}"),
            "",
        ),
        (None, "per_level"),
        &files,
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let (_, zone) = local.replay.unwrap();
    let (spawned, _) = local
        .runtime
        .block_on(zone_spawn(&local.server, local.world, zone, 1))
        .unwrap();
    let opened = |own: &mut Own| {
        own.receives(&local, "the familiar service", |message| match message {
            ServerMessage::ServiceOpen(open) => Some((open.npc, open.service)),
            _ => None,
        })
    };
    // The tamer is not placed yet: the zone's own spawn of template 1.
    let mut npcs = BTreeMap::new();
    assert_eq!(own.fire_with(&local, &mut npcs, select_window(9)).unwrap(), None);
    assert_eq!(opened(&mut own), (spawned, 6));
    let placement: Placement = toml::from_str(&format!("id = 'tamer'\n{tamer}")).unwrap();
    placement.validate().unwrap();
    let placed = local.spawn(&placement, [5.0, 0.0, 5.0], 0.0).unwrap();
    let tamer = placed.id;
    npcs.insert("tamer".into(), placed);
    own.fire_with(&local, &mut npcs, select_window(9)).unwrap();
    assert_eq!(opened(&mut own), (tamer, 6));
    own.fire_with(
        &local,
        &mut npcs,
        Event::Die {
            killer: None,
            entity: Some("tamer".into()),
            hp: None,
        },
    )
    .unwrap();
    own.fire_with(&local, &mut npcs, select_window(9)).unwrap();
    assert_eq!(opened(&mut own), (spawned, 6));
    // The recorded select message opens the window wherever the character stands: a placement far out of the
    // service's range still opens (ISV-082's range-free hook).
    let far: Placement = toml::from_str(&format!(
        "id = 'far'\n{}",
        tamer_row.replace("[6, 4]", "[40, 40]")
    ))
    .unwrap();
    let far = local.spawn(&far, [40.0, 0.0, 40.0], 0.0).unwrap();
    let far_id = far.id;
    npcs.insert("tamer".into(), far);
    own.fire_with(&local, &mut npcs, select_window(9)).unwrap();
    assert_eq!(opened(&mut own), (far_id, 6));
    local.shutdown().unwrap();
}

/// REF-020A: a setup whose `select_window` has no mapping is refused before the replay starts, with the event's
/// reason; one with the preview, the familiar service, the fortune, a form chooser and a showcase starts (Q-2187).
#[test]
fn ref_020a_unmapped_select_window_refuses_the_setup() {
    let temp = tempfile::tempdir().unwrap();
    let event = |body: &str| format!("[[session.start.server_events]]\nt = 1\n{body}\n");
    let error = replay(
        &temp.path().join("unmapped"),
        &placement_start("", &event("event = 'select_window'\nkind = 3")),
    )
    .err()
    .unwrap()
    .to_string();
    assert_eq!(
        error,
        "prerequisite missing: select_window kind 3 has no engine window mapping"
    );
    let mapped: String = [
        "event = 'select_window'\nkind = 11",
        "event = 'select_window'\nkind = 9",
        "event = 'select_window'\nkind = 16",
        "event = 'select_window'\nkind = 'disguise'\nmagic = 601",
        "event = 'show_icon'\nitem = 1001",
    ]
    .into_iter()
    .map(event)
    .collect();
    replay(&temp.path().join("mapped"), &placement_start("", &mapped))
        .unwrap()
        .shutdown()
        .unwrap();
}

/// Q-1761 (REF-020A): placed monsters do not attack on their own during a replay; events drive any fight. An
/// aggressive monster placed beside the character without `hold` strikes nothing on its own, and a `remote_attack`
/// event makes it strike. Released to its own behaviour, the same monster attacks the character, so the fixture's
/// monster is one that would.
#[test]
fn q1761_placed_monsters_do_not_attack_on_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let passive = "experience = 20\naggression = 'passive'";
    let files = NPC_HOOKS.map(|(path, text)| {
        let text = if path == "tables/npc_combat.toml" {
            assert!(text.contains(passive), "{text}");
            text.replace(
                passive,
                "experience = 20\naggression = 'aggressive'\nsearch_range = 6.0\nattack_interval = 0.4",
            )
        } else {
            text.to_owned()
        };
        (path, text)
    });
    let files = files.each_ref().map(|(path, text)| (*path, text.as_str()));
    let local = replay_files(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'wolf'\nkind = 'monster'\ntemplate = 2\nground = [6, 5]\n",
            "",
        ),
        (None, "per_level"),
        &files,
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let character = own.entity;
    let wolf = local
        .spawn(
            &npc_at("wolf", PlacementKind::Monster, 2, [6.0, 5.0]),
            [5.0, 0.0, 5.0],
            0.0,
        )
        .unwrap();
    let id = wolf.id;
    let mut npcs = BTreeMap::from([("wolf".to_owned(), wolf)]);
    let strike = |message: &ServerMessage| {
        matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == id && hit.target == character)
            .then_some(())
    };
    let seen = own.during(&local, Duration::from_millis(1500));
    assert!(!seen.iter().any(|message| strike(message).is_some()), "{seen:?}");
    own.fire_with(
        &local,
        &mut npcs,
        Event::RemoteAttack {
            entity: "wolf".into(),
            target: "character".into(),
        },
    )
    .unwrap();
    own.receives(&local, "the remote_attack strike", strike);
    let seen = own.during(&local, Duration::from_millis(1500));
    assert!(!seen.iter().any(|message| strike(message).is_some()), "{seen:?}");
    let (_, zone) = local.replay.unwrap();
    local
        .runtime
        .block_on(local.server.release_npc_for_test(local.world, zone, id))
        .unwrap();
    own.receives(&local, "the released monster's own strike", strike);
    local.shutdown().unwrap();
}

/// Q-2352 (REF-020A): a held `peaceful` monster placement's `remote_attack` at the character is one blow at its `t`
/// that always lands and takes exactly 5 HP: the character's client gets the monster's own strike (a hit of 5) and its
/// HP 5 lower, and a second such event takes 5 more. The monster strikes nothing else on its own.
#[test]
fn ref_020a_q2352_a_monster_remote_attack_is_one_blow_of_5_hp() {
    let temp = tempfile::tempdir().unwrap();
    let local = hook_replay(
        temp.path(),
        &placement_start(
            "[[session.start.placements]]\nid = 'wolf'\nkind = 'monster'\ntemplate = 2\nground = [6, 5]\n\
             peaceful = true\n",
            "",
        ),
    )
    .unwrap();
    let mut own = Own::enter(&local);
    let character = own.entity;
    let wolf = local
        .spawn(
            &Placement {
                peaceful: true,
                ..npc_at("wolf", PlacementKind::Monster, 2, [6.0, 5.0])
            },
            [5.0, 0.0, 5.0],
            0.0,
        )
        .unwrap();
    let id = wolf.id;
    let mut npcs = BTreeMap::from([("wolf".to_owned(), wolf)]);
    let mut previous = None;
    for _ in 0..2 {
        own.fire_with(
            &local,
            &mut npcs,
            Event::RemoteAttack {
                entity: "wolf".into(),
                target: "character".into(),
            },
        )
        .unwrap();
        // The server sends the character's new HP before the strike's result.
        let (mut hit, mut stats) = (None, None);
        let (hit, stats) = own.receives(&local, "the monster's blow and the character's HP", |message| {
            match message {
                ServerMessage::AttackResult(found) if found.attacker == id => hit = Some(found.clone()),
                ServerMessage::SelfStats(found) if found.hp_source == Some(id) => stats = Some(found.clone()),
                _ => {}
            }
            hit.clone().zip(stats.clone())
        });
        assert_eq!(
            (hit.target, hit.result, hit.damage, hit.kind),
            (
                character,
                cs_proto::AttackOutcome::Hit,
                setup::MONSTER_BLOW_HP,
                Some(cs_proto::AttackKind::Strike)
            )
        );
        let before = previous.unwrap_or(stats.hp_max);
        assert_eq!(before - stats.hp, 5, "{stats:?}");
        previous = Some(stats.hp);
    }
    let seen = own.during(&local, Duration::from_millis(1500));
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == id)),
        "{seen:?}"
    );
    local.shutdown().unwrap();
}

/// Q-1770 (REF-020A `[session.start]`, MCS-081): the replay's server runs with `mall.enabled` on, though the release
/// leaves it off, so an NPC menu with a store choice carries `mall_shown` true; `mall = false` in the start turns it
/// off.
#[test]
fn q1770_replay_npc_menu_shows_the_mall_unless_the_start_turns_it_off() {
    // The hook release's keeper (template 1, the zone's own spawn at [9, 8]) opens menu 1, whose choice is the store.
    let (_, combat) = NPC_HOOKS
        .into_iter()
        .find(|(path, _)| *path == "tables/npc_combat.toml")
        .unwrap();
    let combat = combat.replacen(
        "aggression = 'passive'\n",
        "aggression = 'passive'\nmenu = 1\n",
        1,
    );
    let mut files = NPC_HOOKS.to_vec();
    files.extend([
        ("tables/npc_combat.toml", combat.as_str()),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{ control = 'store', action = 'mall' }]\n",
        ),
    ]);
    for (mall, shown) in [("", true), ("mall = true\n", true), ("mall = false\n", false)] {
        let temp = tempfile::tempdir().unwrap();
        let start =
            placement_start("", "").replacen("[session.start]\n", &format!("[session.start]\n{mall}"), 1);
        let local = replay_files(temp.path(), &start, (None, "per_level"), &files).unwrap();
        let mut own = Own::enter(&local);
        let (_, zone) = local.replay.unwrap();
        let (keeper, _) = local
            .runtime
            .block_on(zone_spawn(&local.server, local.world, zone, 1))
            .unwrap();
        own.send(cs_proto::ClientMessage::Interact(cs_proto::Interact {
            target: keeper,
        }));
        let menu = own.receives(&local, "the keeper's menu", |message| match message {
            ServerMessage::NpcMenu(menu) if menu.npc == keeper => Some((menu.menu, menu.mall_shown)),
            _ => None,
        });
        assert_eq!(menu, (1, Some(shown)), "{mall:?}");
        local.shutdown().unwrap();
    }
}

/// Q-1793 (REF-020A, WKC-050): a start's strip entry carries its `style` (a `wkc.strip.styles` name; without one the
/// `notice` style) and `order` into WAR-112's entry items. Q-1796: an entry without `order` takes 0, whatever
/// NQP-050's `nqp.notice.order` is, so the entries stack in list order above the quest notices. A style the release
/// does not name is refused, naming the item.
#[test]
fn q1793_strip_entries_carry_their_style_and_order_to_the_entry_items() {
    let profile = |styles: &str, quests: &str| {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='strip-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui','wkc']",
            )
            .with("profile/ui/quests_party.toml", quests)
            .with("profile/wkc.toml", format!("[wkc.strip]\nstyles={styles}\n"));
        cs_profile::Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap()
    };
    let entries = |strip: &str| -> Vec<super::super::start::StripEntry> {
        toml::from_str::<toml::Table>(&format!("strip = [{strip}]"))
            .unwrap()
            .remove("strip")
            .unwrap()
            .try_into()
            .unwrap()
    };
    let items = |profile: &cs_profile::Profile, strip: &str| {
        entry_strip_items(profile, &entries(strip)).map(|items| {
            items
                .into_iter()
                .map(|item| (item.key, item.style, item.order))
                .collect::<Vec<_>>()
        })
    };
    let strip = "{ title = 'Event', text = '' }, { title = 'Gold', text = 'Bonus', style = 'premium', order = 4 }, \
                 { title = 'Later', text = '', style = 'notice' }";
    let styles = "['quest','notice','premium']";
    let expected = [
        ("notice.1".to_owned(), 1, 0),
        ("notice.2".to_owned(), 2, 4),
        ("notice.3".to_owned(), 1, 0),
    ];
    assert_eq!(items(&profile(styles, ""), strip).unwrap(), expected);
    let all = entry_strip_items(&profile(styles, ""), &entries(strip)).unwrap();
    assert_eq!(
        (&all[1].label, &all[1].text, all[1].minutes),
        (
            &cs_proto::Text::Literal("Gold".into()),
            &cs_proto::Text::Literal("Bonus".into()),
            None
        )
    );
    // The default does not follow the quest notices' order, even at its top.
    for quests in ["[nqp.notice]\norder = 5\n", "[nqp.notice]\norder = 65535\n"] {
        assert_eq!(
            items(&profile(styles, quests), strip).unwrap(),
            expected,
            "{quests}"
        );
    }
    // Without a `notice` style, an entry without `style` takes the first, as before.
    assert_eq!(
        items(&profile("['premium']", ""), "{ title = 'Event', text = '' }").unwrap(),
        [("notice.1".to_owned(), 0, 0)]
    );
    for (styles, strip, field) in [
        (
            styles,
            "{ title = 'Event', text = '', style = 'gold' }",
            "session.start.strip item 1: style \"gold\" is not a wkc.strip.styles name",
        ),
        (
            "['notice']",
            "{ title = 'Event', text = '' }, { title = 'Gold', text = '', style = 'premium' }",
            "session.start.strip item 2: style \"premium\"",
        ),
    ] {
        let error = items(&profile(styles, ""), strip).unwrap_err().to_string();
        assert!(error.contains(field), "{strip}: {error}");
    }
}

/// Q-1823 (REF-020A): `letters` lists letters in the order they were sent; each entry is sent after the one before
/// it, so the last is the newest.
#[test]
fn q1823_start_letters_are_sent_in_list_order() {
    use cs_storage::social;
    let temp = tempfile::tempdir().unwrap();
    let start = format!(
        "[session.start]\nletters = [\
         {{ from = 'Sender', title = 'One', text = 'a' }}, \
         {{ from = 'Sender', title = 'Two', text = 'b' }}, \
         {{ from = 'Sender', title = 'Three', text = 'c' }}]\n{CHARACTER}"
    );
    let local = replay(temp.path(), &start).unwrap();
    let (character, _) = local.replay.unwrap();
    let reply = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .world_request(WorldRequest::Social(Box::new(social::Request::Mailbox(
                    character,
                ))))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Social(social::Response::Mailbox(letters)) = reply else {
        panic!("{reply:?}")
    };
    let mut sent = letters
        .iter()
        .map(|letter| (letter.subject.as_str(), letter.sent))
        .collect::<Vec<_>>();
    sent.sort_by_key(|&(_, sent)| sent);
    assert_eq!(
        sent.iter().map(|&(subject, _)| subject).collect::<Vec<_>>(),
        ["One", "Two", "Three"],
        "{sent:?}"
    );
    assert!(sent.windows(2).all(|pair| pair[0].1 < pair[1].1), "{sent:?}");
    local.shutdown().unwrap();
}

/// Q-1824 (REF-020A): a start letter expires as CSS-111 would post it: `mail.unread_days` (7 by default) after it was
/// sent, and a read letter the same while `mail.read_extends` is off.
#[test]
fn q1824_start_letters_expire_as_posted() {
    use cs_storage::social;
    let temp = tempfile::tempdir().unwrap();
    let start = format!(
        "[session.start]\nletters = [\
         {{ from = 'Sender', title = 'Unread', text = 'a' }}, \
         {{ from = 'Sender', title = 'Read', text = 'b', read = true }}]\n{CHARACTER}"
    );
    let local = replay(temp.path(), &start).unwrap();
    let (character, _) = local.replay.unwrap();
    let reply = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .world_request(WorldRequest::Social(Box::new(social::Request::Mailbox(
                    character,
                ))))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Social(social::Response::Mailbox(letters)) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(letters.len(), 2, "{letters:?}");
    for letter in &letters {
        // `sent` steps back one second per later entry (Q-1823); the lifetime is counted from the replay's start.
        let age = letter.expires - letter.sent;
        assert!(
            (7 * cs_storage::SECS_PER_DAY..=7 * cs_storage::SECS_PER_DAY + 2).contains(&age),
            "{}: {age}",
            letter.subject
        );
    }
    local.shutdown().unwrap();
}

/// Q-1824 (REF-020A): the start's `mail_capacity` is the capacity the character's mail list shows, in place of the
/// release's own.
#[test]
fn q1824_mail_capacity_is_the_capacity_the_mail_list_shows() {
    let temp = tempfile::tempdir().unwrap();
    let start = format!("[session.start]\nmail_capacity = 10\n{CHARACTER}");
    let local = hook_replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    own.send(cs_proto::ClientMessage::MailListRequest(
        cs_proto::MailListRequest {},
    ));
    let capacity = own.receives(&local, "the character's MailList", |message| match message {
        ServerMessage::MailList(list) => Some(list.capacity),
        _ => None,
    });
    assert_eq!(capacity, 10);
    local.shutdown().unwrap();
}

/// Q-1836's synthetic content: three creation stats (`strength` 1, `stamina` 2, `focus` 3) with two classes of
/// different bases, the two point pools, levels up to 12, and rules where every maximum comes from a stat:
/// `derive_stats` gives hp_max 10 × stamina (at least 1), mp_max 5 × focus and a `weight_limit` of 10 × strength,
/// which `carry_capacity` returns; so a character with an empty stat list has maximum HP 1 and capacity 0.
/// `level_rewards` gives 3 stat points while strength and the unspent points are below 20 + the new level, and
/// 2 skill points.
const BASE_STATS_FILES: &[(&str, &str)] = &[
    (
        "tables/classes.toml",
        "[[row]]\nid = 1\nname = 'class.first'\ncreate_slot = 1\n\
         [[row]]\nid = 2\nname = 'class.second'\ncreate_slot = 2\n\
         [[row]]\nid = 3\nname = 'class.second_master'\nline = 2\n",
    ),
    (
        "strings/en/class.toml",
        "'class.first' = 'First'\n'class.second' = 'Second'\n'class.second_master' = 'Second master'\n",
    ),
    (
        "strings/en/stat.toml",
        "'stat.strength' = 'Strength'\n'stat.stamina' = 'Stamina'\n'stat.focus' = 'Focus'\n",
    ),
    (
        "tables/creation_stats.toml",
        "[[row]]\nid = 1\nname = 'stat.strength'\nui_key = 'strength'\norder = 1\n\
         [[row]]\nid = 2\nname = 'stat.stamina'\nui_key = 'stamina'\norder = 2\n\
         [[row]]\nid = 3\nname = 'stat.focus'\nui_key = 'focus'\norder = 3\n",
    ),
    (
        "tables/creation.toml",
        "[[row]]\nid = 1\nrace = 1\nclass = 1\nbase = [10, 10, 10]\npoints = 5\nright_hand = 0\nleft_hand = 0\nparts = []\n\
         [[row]]\nid = 2\nrace = 1\nclass = 2\nbase = [5, 20, 15]\npoints = 5\nright_hand = 0\nleft_hand = 0\nparts = []\n",
    ),
    (
        "tables/stats.toml",
        "[[row]]\nid = 1\nkey = 'strength'\n[[row]]\nid = 2\nkey = 'stamina'\n[[row]]\nid = 3\nkey = 'focus'\n\
         [[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n",
    ),
    (
        "tables/levels.toml",
        "[[row]]\nlevel = 1\nexperience = 100\n[[row]]\nlevel = 2\nexperience = 200\n\
         [[row]]\nlevel = 3\nexperience = 300\n[[row]]\nlevel = 4\nexperience = 400\n\
         [[row]]\nlevel = 5\nexperience = 500\n[[row]]\nlevel = 6\nexperience = 600\n\
         [[row]]\nlevel = 7\nexperience = 700\n[[row]]\nlevel = 8\nexperience = 800\n\
         [[row]]\nlevel = 9\nexperience = 900\n[[row]]\nlevel = 10\nexperience = 1000\n\
         [[row]]\nlevel = 11\nexperience = 1100\n[[row]]\nlevel = 12\nexperience = 1200\n",
    ),
    (
        "profile/rules/stats.luau",
        r#"
return {
    derive_stats = function(c)
        local s = c.stats
        return {
            hp_max = math.max(1, 10 * (s.stamina or 0)),
            mp_max = 5 * (s.focus or 0),
            attack_interval = 1.5,
            attack_reach = 2,
            values = { weight_limit = 10 * (s.strength or 0) },
        }
    end,
    carry_capacity = function(c) return math.floor(c.stats.weight_limit or 0) end,
    level_rewards = function(c, level)
        local b = c.base_stats
        local below = (b.strength or 0) + b.free_stat_points < 20 + level
        return { stat_points = if below then 3 else 0, skill_points = 2 }
    end,
}
"#,
    ),
];

/// A level-12 start of class 2 with `character` added, replayed on [`BASE_STATS_FILES`].
fn base_stats_replay(root: &Path, character: &str) -> Result<Embedded> {
    class_stats_replay(root, 2, character)
}

/// A level-12 start of `class` with `character` added, replayed on [`BASE_STATS_FILES`].
fn class_stats_replay(root: &Path, class: u16, character: &str) -> Result<Embedded> {
    let start = format!(
        "[session.start]\n[session.start.character]\nrace = 1\nclass = {class}\nlevel = 12\nzone = 1\n\
         position = [5, 0, 5]\nheading = 0\n{character}"
    );
    replay_files(root, &start, (None, "per_level"), BASE_STATS_FILES)
}

/// The replay character's stored stats as (id, value), by id.
fn stored_stats(local: &Embedded) -> Vec<(u16, i32)> {
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    let mut stats: Vec<_> = character
        .state
        .stats
        .iter()
        .map(|stat| (stat.id, stat.value))
        .collect();
    stats.sort_unstable();
    stats
}

/// The entered character's hp, hp_max, mp, mp_max and carry capacity, as its entry gives them.
fn entered_vitals(local: &Embedded) -> (u32, u32, u32, u32, u32) {
    let (enter, entry) = local.runtime.block_on(async {
        let (_bot, enter, entry) = login_own(local).await;
        (enter, entry)
    });
    let own = enter.self_state;
    let capacity = entry.inventory.map(|inventory| inventory.capacity);
    (own.hp, own.hp_max, own.mp, own.mp_max, capacity.unwrap())
}

/// Q-1836 (REF-020A): a start without `stats` starts from what creation gives: its race and class creation base
/// stats (class 2's, not class 1's), with the stat points levels 2 to 12 earn under `level_rewards` unspent as
/// `free_stat_points`. Each level's call sees the points the earlier ones gave, so the rule stops at level 10:
/// 9 × 3 = 27, not 11 × 3. The maximums are derived from those stats, never the empty list's HP 1 and capacity 0, and
/// a recorded `hp` above the maximum is clamped to it.
#[test]
fn q1836_start_without_stats_gets_the_creation_base_and_the_level_points() {
    let temp = tempfile::tempdir().unwrap();
    let local = base_stats_replay(temp.path(), "hp = 5000\n").unwrap();
    assert_eq!(stored_stats(&local), [(1, 5), (2, 20), (3, 15), (30, 27)]);
    // hp_max 10 × 20, mp_max 5 × 15, capacity 10 × 5; hp 5000 clamped, mp left out so at its maximum.
    assert_eq!(entered_vitals(&local), (200, 200, 75, 75, 50));
    local.shutdown().unwrap();
}

/// Q-1836 (REF-020A): a class no creation row names (class 3, reached by a class change, `line` = 2) starts from
/// its line's creation base, so a master class without `stats` is not left with an empty stat list.
#[test]
fn q1836_a_class_without_a_creation_row_starts_from_its_lines_base() {
    let temp = tempfile::tempdir().unwrap();
    let local = class_stats_replay(temp.path(), 3, "").unwrap();
    assert_eq!(stored_stats(&local), [(1, 5), (2, 20), (3, 15), (30, 27)]);
    local.shutdown().unwrap();
}

/// Q-1836 (REF-020A): a start without `stats` that gives `free_stat_points` keeps that value over the level's
/// points, on the creation base.
#[test]
fn q1836_explicit_free_stat_points_win_over_the_level_points() {
    let temp = tempfile::tempdir().unwrap();
    let local = base_stats_replay(temp.path(), "free_stat_points = 4\n").unwrap();
    assert_eq!(stored_stats(&local), [(1, 5), (2, 20), (3, 15), (30, 4)]);
    local.shutdown().unwrap();
}

/// Q-1836 (REF-020A): `level_rewards` sees each stat by its `stats` row key, as the server names it, even where the
/// creation `ui_key` for the same id differs and sorts after it. Read by the creation names, `strength` would be
/// missing and every level from 2 to 12 would give 3 points (33).
#[test]
fn q1836_level_rewards_names_stats_by_their_stats_key() {
    let temp = tempfile::tempdir().unwrap();
    let files: Vec<_> = BASE_STATS_FILES
        .iter()
        .map(|&(path, text)| match path {
            "tables/creation_stats.toml" => (
                path,
                "[[row]]\nid = 1\nname = 'stat.strength'\nui_key = 'z_strength'\norder = 1\n\
                 [[row]]\nid = 2\nname = 'stat.stamina'\nui_key = 'z_stamina'\norder = 2\n\
                 [[row]]\nid = 3\nname = 'stat.focus'\nui_key = 'z_focus'\norder = 3\n",
            ),
            _ => (path, text),
        })
        .collect();
    let start = "[session.start]\n[session.start.character]\nrace = 1\nclass = 2\nlevel = 12\nzone = 1\n\
                 position = [5, 0, 5]\nheading = 0\n";
    let local = replay_files(temp.path(), start, (None, "per_level"), &files).unwrap();
    assert_eq!(stored_stats(&local), [(1, 5), (2, 20), (3, 15), (30, 27)]);
    local.shutdown().unwrap();
}

/// Q-1836 (REF-020A): a start with `stats` is seeded as before Q-1836: only the recorded stats, no creation base and
/// no level points, so its maximums come from those stats alone (no stamina: HP 1).
#[test]
fn q1836_start_with_stats_is_seeded_as_recorded() {
    let temp = tempfile::tempdir().unwrap();
    let local = base_stats_replay(temp.path(), "stats = { strength = 40 }\n").unwrap();
    assert_eq!(stored_stats(&local), [(1, 40)]);
    assert_eq!(entered_vitals(&local), (1, 1, 0, 0, 400));
    local.shutdown().unwrap();
}

/// The stored ruler of each nation that has one (WAR-090), as the server restores them when it starts.
fn stored_rulers(local: &Embedded) -> BTreeMap<u8, CharId> {
    let reply = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .world_request(WorldRequest::Rulers(cs_storage::rulers::Request::Load(
                    local.world,
                )))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Rulers(snapshot) = reply else {
        panic!("{reply:?}")
    };
    snapshot
        .nations
        .into_iter()
        .filter_map(|(nation, rows)| Some((nation, rows.nation.ruler?)))
        .collect()
}

/// REF-020A (WAR-090): the character's `king`, in `[session.start.character]` or `[session.start]`, makes it its
/// nation's ruler in the stored ruler state, with no note left for it.
#[test]
fn ref_020a_start_king_is_its_nations_ruler() {
    let temp = tempfile::tempdir().unwrap();
    for (index, start) in [
        format!("[session.start]\n{CHARACTER}king = true\n"),
        format!("[session.start]\nking = true\n{CHARACTER}"),
    ]
    .into_iter()
    .enumerate()
    {
        let local = replay(&temp.path().join(index.to_string()), &start).unwrap();
        let (id, _) = local.replay.unwrap();
        let nation = local
            .runtime
            .block_on(local.server.storage().load_character(id).unwrap())
            .unwrap()
            .unwrap()
            .nation;
        assert_eq!(stored_rulers(&local), BTreeMap::from([(nation, id)]), "{start}");
        assert!(
            !local.notes.iter().any(|note| note.contains("king")),
            "{:?}",
            local.notes
        );
        local.shutdown().unwrap();
    }
}

/// REF-020A (WAR-090): a player placement's `king` makes the placed character its own nation's ruler; with the
/// character king of the other nation, each nation has its own ruler.
#[test]
fn ref_020a_placement_king_is_its_nations_ruler() {
    let temp = tempfile::tempdir().unwrap();
    let placement = "[[session.start.placements]]\nid = 'other'\nkind = 'player'\nname = 'Other'\nnation = 1\nking = true\n";
    let alone = format!("[session.start]\n{CHARACTER}nation = 2\n{placement}");
    let local = nation_replay(&temp.path().join("alone"), &alone).unwrap();
    assert_eq!(
        stored_rulers(&local),
        BTreeMap::from([(1, local.players["other"].character)])
    );
    assert!(
        !local.notes.iter().any(|note| note.contains("king")),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();
    let both = format!("[session.start]\n{CHARACTER}nation = 2\nking = true\n{placement}");
    let local = nation_replay(&temp.path().join("both"), &both).unwrap();
    assert_eq!(
        stored_rulers(&local),
        BTreeMap::from([
            (1, local.players["other"].character),
            (2, local.replay.unwrap().0)
        ])
    );
    local.shutdown().unwrap();
}

/// REF-020A (WAR-090): a nation has one ruler, so a start making two kings of one nation (the character and a
/// placement, or two placements) is refused, naming both fields.
#[test]
fn ref_020a_two_kings_of_one_nation_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let placed = |id: &str| {
        format!(
            "[[session.start.placements]]\nid = '{id}'\nkind = 'player'\nname = '{id}'\nnation = 2\nking = true\n"
        )
    };
    for (index, (character, placements, refused)) in [
        (
            "king = true\n",
            placed("rival"),
            "character.king and placement \"rival\".king both make a king of nation 2",
        ),
        (
            "",
            placed("first") + &placed("second"),
            "placement \"first\".king and placement \"second\".king both make a king of nation 2",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let start = format!("[session.start]\n{CHARACTER}nation = 2\n{character}{placements}");
        let error = nation_replay(&temp.path().join(index.to_string()), &start)
            .err()
            .unwrap();
        assert!(error.to_string().starts_with(refused), "{error}");
    }
}

/// The result of a WAR-093 `royal_order` the capture's own character sends after entering.
fn royal_order(local: &Embedded) -> cs_proto::WkcCode {
    local.runtime.block_on(async {
        let (mut bot, _, _) = login_own(local).await;
        bot.send(cs_proto::ClientMessage::RulerCommand(cs_proto::RulerCommand {
            command: cs_proto::RulerCommandKind::RoyalOrder,
            rate: None,
            amount: None,
            weather: None,
            name: None,
            text: Some("Hold the line".into()),
        }))
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let message = tokio::time::timeout_at(deadline, bot.recv())
                .await
                .expect("no RulerCommandResult")
                .unwrap();
            if let ServerMessage::RulerCommandResult(result) = message {
                assert_eq!(result.command, cs_proto::RulerCommandKind::RoyalOrder);
                return result.code;
            }
        }
    })
}

/// REF-020A (WAR-093): the replay's server takes a king start's character as its nation's ruler, so its royal order
/// is accepted; without `king` it is `not_ruler`.
#[test]
fn ref_020a_king_start_issues_a_royal_order() {
    let temp = tempfile::tempdir().unwrap();
    for (index, (king, code)) in [
        ("", cs_proto::WkcCode::NotRuler),
        ("king = true\n", cs_proto::WkcCode::Ok),
    ]
    .into_iter()
    .enumerate()
    {
        let start = format!("[session.start]\n{CHARACTER}{king}");
        let local = replay(&temp.path().join(index.to_string()), &start).unwrap();
        assert_eq!(royal_order(&local), code, "{start}");
        local.shutdown().unwrap();
    }
}

/// War 5, an event war over zone 2: a start in zone 1 needs no war, and may open it.
const EVENT_WAR: [(&str, &str); 1] = [(
    "profile/war.toml",
    "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n",
)];

/// The `(index, owner)` and `(nation, score)` pairs of a `WarInfoRequest` answer.
type WarAnswer = (Vec<(u8, u8)>, Vec<(u8, i32)>);

impl Own {
    /// Reads what the character's client gets until nothing more arrives for 300 ms.
    fn settle(&mut self, local: &Embedded) {
        local.runtime.block_on(async {
            while let Ok(message) = tokio::time::timeout(Duration::from_millis(300), self.bot.recv()).await {
                message.unwrap();
            }
        });
    }

    /// The character's client's `WarInfoRequest` for `war`, as the world map sends it, and the server's answer: the
    /// `(index, owner)` and `(nation, score)` pairs.
    fn war_info(&mut self, local: &Embedded, war: u16) -> WarAnswer {
        self.settle(local);
        self.send(cs_proto::ClientMessage::WarInfoRequest(
            cs_proto::WarInfoRequest { war },
        ));
        let owners = self.receives(local, "the WarObjectives answer", |message| match message {
            ServerMessage::WarObjectives(answer) if answer.war == war => {
                Some(answer.owners.iter().map(|row| (row.index, row.owner)).collect())
            }
            _ => None,
        });
        let scores = self.receives(local, "the WarScore answer", |message| match message {
            ServerMessage::WarScore(answer) if answer.war == war => {
                Some(answer.scores.iter().map(|row| (row.nation, row.score)).collect())
            }
            _ => None,
        });
        (owners, scores)
    }
}

/// A setup's `warmap_flags` owners [1, 2, 1] and `warmap_score` 40 to 15 for `war`.
fn warmap_setup(war: Option<u16>) -> [Event; 2] {
    [
        Event::WarmapFlags {
            war,
            owners: vec![1, 2, 1],
        },
        Event::WarmapScore {
            war,
            nation1: 40,
            nation2: 15,
        },
    ]
}

/// Q-1926 (REF-020A): with no war open, the server's answer to the character's own `WarInfoRequest` after a setup's
/// `warmap_flags` and `warmap_score` carries their owners and score, and after a `warmap_flag_change` the changed
/// owner; each event still sends its own message.
#[test]
fn q1926_warmap_events_set_the_war_info_answer_with_no_war_open() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(temp.path(), &war_start(""), (None, "per_level"), &EVENT_WAR).unwrap();
    assert_eq!(war_phase(&local, 5), "Closed");
    let mut own = Own::enter(&local);
    for event in warmap_setup(Some(5)) {
        own.fire(&local, event).unwrap();
    }
    own.receives(&local, "the warmap_score message", |message| {
        matches!(message, ServerMessage::WarScore(score) if score.war == 5).then_some(())
    });
    assert_eq!(
        own.war_info(&local, 5),
        (vec![(0, 1), (1, 2), (2, 1)], vec![(1, 40), (2, 15)])
    );
    own.fire(
        &local,
        Event::WarmapFlagChange {
            war: Some(5),
            flag: 1,
            owner: 1,
        },
    )
    .unwrap();
    // The server answers one `WarInfoRequest` per connection every 2 s, on the replay's clock (Q-2023).
    local.runtime.advance_by(Duration::from_millis(2100)).unwrap();
    assert_eq!(
        own.war_info(&local, 5),
        (vec![(0, 1), (1, 1), (2, 1)], vec![(1, 40), (2, 15)])
    );
    local.shutdown().unwrap();
}

/// Q-1926 (REF-020A): with the start's war open, the answer to the character's own `WarInfoRequest` after a setup's
/// `warmap_flags` and `warmap_score` (without `war`: the start's war, Q-1733) carries their owners and score in place
/// of the open war's own.
#[test]
fn q1926_warmap_events_set_the_war_info_answer_with_the_war_open() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay_files(
        temp.path(),
        &war_start("war = 5\n"),
        (None, "per_level"),
        &EVENT_WAR,
    )
    .unwrap();
    assert_eq!(war_phase(&local, 5), "Open");
    let mut own = Own::enter(&local);
    for event in warmap_setup(None) {
        own.fire(&local, event).unwrap();
    }
    assert_eq!(
        own.war_info(&local, 5),
        (vec![(0, 1), (1, 2), (2, 1)], vec![(1, 40), (2, 15)])
    );
    local.shutdown().unwrap();
}

/// The synthetic release's zones with zone 1 taxed by `tax` (such as `tax_nation = 1`, WAR-094, WAR-103).
fn taxed_zones(tax: &str) -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", &format!("id = 1\n{tax}\n"), 1)
}

/// A war profile with nations' tax at most 8 % and 2 % at first (WAR-094), and castle 1 of siege war 7 (zone 2),
/// whose towns are zones 1 and 2, at most 12 % and 3 % at first (WAR-100).
const TAX_WAR: &str = "[ruler]\ntax_max = 8\ntax_default = 2\n\
    [[war]]\nid = 7\nname = 'war.siege'\nkind = 'siege'\nzones = [2]\nmax_minutes = 1\n\
    [[castle.definitions]]\nid = 1\nname = 'castle.keep'\nwar = 7\nchallengers = 1\ntowns = [[1], [2]]\n\
    rate_max = 12\nrate_default = 3\n";

/// Starts `start`'s replay on a release with [`NATIONS`] and their names, [`TAX_WAR`] and zone 1 taxed by `tax`.
fn tax_replay(root: &Path, start: &str, tax: &str) -> Result<Embedded> {
    let (path, bytes) = nation_names();
    let zones = taxed_zones(tax);
    let release = release(
        &root.join("content"),
        None,
        "per_level",
        &[
            NATIONS[0],
            ("profile/war.toml", TAX_WAR),
            ("tables/zones.toml", zones.as_str()),
        ],
        &[(&path, &bytes)],
    );
    replay_release(root, start, &release)
}

/// The tax rate the server gives zone 1 in the `ZoneRules` the capture's own character receives on entry.
fn entry_tax(local: &Embedded) -> u8 {
    local.runtime.block_on(async {
        let (_bot, _, entry) = login_own(local).await;
        entry.rules.expect("no ZoneRules on entry").tax_percent
    })
}

/// The stored nation rows (WAR-130), as the server restores them when it starts.
fn stored_nations(local: &Embedded) -> BTreeMap<u8, cs_storage::rulers::NationRows> {
    let reply = local
        .runtime
        .block_on(
            local
                .server
                .storage()
                .world_request(WorldRequest::Rulers(cs_storage::rulers::Request::Load(
                    local.world,
                )))
                .unwrap(),
        )
        .unwrap();
    let WorldResponse::Rulers(snapshot) = reply else {
        panic!("{reply:?}")
    };
    snapshot.nations
}

/// Q-1965 (REF-020A, WAR-094): a start's `nation_tax` is each nation's stored rate, which the server taxes zone 1
/// (`tax_nation = 1`) by from entry; a nation the start makes a king of keeps its ruler, and a nation without a king
/// gets a row with no ruler. The note naming the frame is a setup note. Without `nation_tax` the zone has
/// `ruler.tax_default`.
#[test]
fn q1965_nation_tax_is_the_rate_the_server_taxes_by() {
    let temp = tempfile::tempdir().unwrap();
    let start = format!(
        "[session.start]\n\
         nation_tax = [{{ nation = 'Hill', rate = 7 }}, {{ nation = 2, rate = 5, rate_notes = 'prose' }}]\n\
         nation_tax_notes = 'frame 3 quotes a 70 purchase at 74'\n{CHARACTER}nation = 1\nking = true\n"
    );
    let local = tax_replay(&temp.path().join("taxed"), &start, "tax_nation = 1").unwrap();
    let nations = stored_nations(&local);
    assert_eq!(nations[&1].nation.rate, 7);
    assert_eq!(nations[&1].nation.ruler, Some(local.replay.unwrap().0));
    assert_eq!(nations[&2].nation.rate, 5);
    assert_eq!(nations[&2].nation.ruler, None);
    assert!(
        local.notes.iter().any(|note| note
            == "nation_tax set before entry: nation 1 at 7%, nation 2 at 5% (Q-1965): frame 3 quotes a 70 purchase \
                at 74"),
        "{:?}",
        local.notes
    );
    assert_eq!(entry_tax(&local), 7);
    local.shutdown().unwrap();
    let plain = format!("[session.start]\n{CHARACTER}nation = 1\n");
    let local = tax_replay(&temp.path().join("plain"), &plain, "tax_nation = 1").unwrap();
    assert!(stored_nations(&local).is_empty());
    assert!(
        !local.notes.iter().any(|note| note.contains("Q-1965")),
        "{:?}",
        local.notes
    );
    assert_eq!(entry_tax(&local), 2);
    local.shutdown().unwrap();
}

/// Q-1965 (REF-020A): a `nation_tax` entry is refused before anything is seeded when the release does not define its
/// nation, its rate is above `ruler.tax_max`, or it names a nation another entry names (by ID or by name).
#[test]
fn q1965_nation_tax_the_release_cannot_take_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    for (index, (entries, refused)) in [
        (
            "{ nation = 'Hills', rate = 1 }",
            "session.start.nation_tax names nation \"Hills\", which the release does not define (Q-1965)",
        ),
        (
            "{ nation = 9, rate = 1 }",
            "session.start.nation_tax names nation 9, which the release does not define (Q-1965)",
        ),
        (
            "{ nation = 'Hill', rate = 9 }",
            "session.start.nation_tax rate 9 for nation 1 is above ruler.tax_max (8) (Q-1965)",
        ),
        (
            "{ nation = 1, rate = 1 }, { nation = 'hill', rate = 2 }",
            "session.start.nation_tax lists nation 1 twice (Q-1965)",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let start =
            format!("[session.start]\nnation_tax = [{entries}]\nnation_tax_notes = 'frame 3'\n{CHARACTER}");
        let error = tax_replay(&temp.path().join(index.to_string()), &start, "tax_nation = 1")
            .err()
            .unwrap();
        assert_eq!(error.to_string(), refused);
    }
    // At the maximum it is taken.
    let start = format!(
        "[session.start]\nnation_tax = [{{ nation = 1, rate = 8 }}]\nnation_tax_notes = 'frame 3'\n\
         {CHARACTER}"
    );
    let local = tax_replay(&temp.path().join("max"), &start, "tax_nation = 1").unwrap();
    assert_eq!(stored_nations(&local)[&1].nation.rate, 8);
    local.shutdown().unwrap();
}

/// Q-1966 (REF-020A, WAR-103): a start's `castle_tax` is the castle town's stored rate, whoever owns the castle (here
/// no one), which the server taxes zone 1 (`tax_castle = 1`, `tax_town = 0`) by from entry; the castle's other town
/// keeps `rate_default`. The note naming the frame is a setup note. Without `castle_tax` the zone has `rate_default`.
#[test]
fn q1966_castle_tax_is_the_town_rate_the_server_taxes_by() {
    let temp = tempfile::tempdir().unwrap();
    let start = format!(
        "[session.start]\ncastle_tax = [{{ castle = 1, town = 0, rate = 10 }}]\n\
         castle_tax_notes = 'frame 2 quotes a 70 purchase at 77'\n{CHARACTER}"
    );
    let taxed = "tax_castle = 1\ntax_town = 0";
    let local = tax_replay(&temp.path().join("taxed"), &start, taxed).unwrap();
    let castles = local
        .runtime
        .block_on(local.server.storage().castles(local.world).unwrap())
        .unwrap();
    let rows: Vec<_> = castles
        .iter()
        .map(|castle| (castle.id, castle.owner, castle.rates.clone()))
        .collect();
    assert_eq!(rows, [(1, None, vec![10, 3])]);
    assert!(
        local.notes.iter().any(|note| note
            == "castle_tax set before entry: castle 1 town 0 at 10% (Q-1966): frame 2 quotes a 70 purchase at 77"),
        "{:?}",
        local.notes
    );
    assert_eq!(entry_tax(&local), 10);
    local.shutdown().unwrap();
    let plain = format!("[session.start]\n{CHARACTER}");
    let local = tax_replay(&temp.path().join("plain"), &plain, taxed).unwrap();
    assert!(
        !local.notes.iter().any(|note| note.contains("Q-1966")),
        "{:?}",
        local.notes
    );
    assert_eq!(entry_tax(&local), 3);
    local.shutdown().unwrap();
}

/// Q-1966 (REF-020A): a `castle_tax` entry is refused before anything is seeded when its castle is no
/// `castle.definitions` castle, its town is no index of the castle's towns, or its rate is above the castle's
/// `rate_max`.
#[test]
fn q1966_castle_tax_the_release_cannot_take_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    for (index, (entry, refused)) in [
        (
            "{ castle = 2, town = 0, rate = 1 }",
            "session.start.castle_tax names castle 2, which is not a castle.definitions castle of the release (Q-1966)",
        ),
        (
            "{ castle = 1, town = 2, rate = 1 }",
            "session.start.castle_tax town 2 is not a town of castle 1, which has 2 (Q-1966)",
        ),
        (
            "{ castle = 1, town = 1, rate = 13 }",
            "session.start.castle_tax rate 13 for castle 1 town 1 is above its rate_max (12) (Q-1966)",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let start = format!(
            "[session.start]\ncastle_tax = [{entry}]\ncastle_tax_notes = 'frame 2'\n{CHARACTER}"
        );
        let error = tax_replay(&temp.path().join(index.to_string()), &start, "")
            .err()
            .unwrap();
        assert_eq!(error.to_string(), refused);
    }
    // Town 1 at the maximum is taken; town 0 keeps the default.
    let start = format!(
        "[session.start]\ncastle_tax = [{{ castle = 1, town = 1, rate = 12 }}]\n\
         castle_tax_notes = 'frame 2'\n{CHARACTER}"
    );
    let local = tax_replay(&temp.path().join("max"), &start, "").unwrap();
    let castles = local
        .runtime
        .block_on(local.server.storage().castles(local.world).unwrap())
        .unwrap();
    assert_eq!(castles.len(), 1);
    assert_eq!(castles[0].rates, [3, 12]);
    local.shutdown().unwrap();
}

/// REF-030 (Q-2212, Q-2224): the embedded server sends a start that is no first session (`first_session` false or
/// absent) no entry `StoryScene`: the setup sets cs-server's login hook for the replay's own character, so its login
/// runs the release's `on_login` event without the event's scene, and the event's other work still commits. Read at
/// the server's own output, before any replay link. A `first_session = true` start's login sends the scene.
#[test]
fn ref_030_q2212_q2224_embedded_server_sends_no_entry_story_scene_without_a_first_session() {
    const SCENE: u32 = 31;
    let temp = tempfile::tempdir().unwrap();
    let files = [
        ("profile/world/quests_party.toml", "[events]\non_login = 950\n"),
        (
            "events/global.csevt",
            "format = 1\n[[event]]\nid = 950\n\
             do = [{op = 'set_var', name = 'logins', add = 1}, {op = 'story_scene', scene = 31}]\n",
        ),
    ];
    for (first_session, sent) in [
        ("", false),
        ("first_session = false\n", false),
        ("first_session = true\n", true),
    ] {
        let root = temp.path().join(format!("case-{}", first_session.len()));
        let local = replay_files(
            &root,
            &session_start(first_session, "grade = 3\n"),
            (None, "per_level"),
            &files,
        )
        .unwrap();
        let (character, _) = local.replay.unwrap();
        let (_, after) = enter_own(&local);
        let scenes: Vec<u32> = after
            .iter()
            .filter_map(|message| match message {
                ServerMessage::StoryScene(scene) => Some(scene.scene),
                _ => None,
            })
            .collect();
        let expected: &[u32] = if sent { &[SCENE] } else { &[] };
        assert_eq!(scenes, expected, "{first_session:?}");
        // The login event ran either way: only its scene was skipped.
        let saved = local
            .runtime
            .block_on(local.server.storage().load_character(character).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            saved.state.events.vars.get("logins"),
            Some(&1),
            "{first_session:?}"
        );
        local.shutdown().unwrap();
    }
}

/// Q-2002 (REF-035): `start` with `quests_held` and its note inside `[session.start]`.
fn holding(start: &str, held: &str) -> String {
    start.replacen(
        "[session.start]\n",
        &format!("[session.start]\nquests_held = [{held}]\nquests_held_notes = 'no quest state'\n"),
        1,
    )
}

/// Q-2002, Q-2228, Q-2229 (REF-035): the replay's server neither starts nor completes a held quest, and in a start
/// that is no first session one the start does not list is seeded active at its first step. With `first_session` the
/// release's server starts the first-login quest at entry, and without it the seeding marks it done; held, the
/// stored character of a later session has it active at step 1 with no completions and the entry lists it so, while
/// a first session's has no record of it and the entry lists none (its intro plays and the replay closes it, Q-2136);
/// the entry never updates it, the replay's server reads it with no automatic offer and no `quest_scripts` row, the
/// replay's client mounts the same copy (`quests` is a `both` table), and a setup note gives the start's note. The
/// row's other cells are the release's.
#[test]
fn q2002_q2228_q2229_a_held_quest_is_seeded_active_after_a_first_session_and_never_started() {
    let temp = tempfile::tempdir().unwrap();
    let scripts = [
        (
            "tables/quest_scripts.toml",
            "[[row]]\nquest = 91\nstart_event = 900\n",
        ),
        (
            "events/global.csevt",
            "format = 1\n[[event]]\nid = 900\ndo = [{op = 'set_var', name = 'held', value = 1}]\n",
        ),
    ];
    let roles = BTreeMap::from([("tables/quest_scripts.cstbl", cs_pack_core::Role::Server)]);
    let release =
        |root: &Path| release_roles(&root.join("content"), (None, "per_level"), &scripts, &[], &roles);
    // The release's server starts the quest at a first session's entry.
    let first = session_start("first_session = true\n", "grade = 3\n");
    let root = temp.path().join("free");
    let local = replay_release(&root, &first, &release(&root)).unwrap();
    let (_, updates) = enter_own_character(&local);
    assert!(
        updates.iter().any(|update| update.record.quest == INTRO),
        "{updates:?}"
    );
    assert!(local.client_release.is_none());
    local.shutdown().unwrap();
    for first_session in ["true", "false"] {
        let start = holding(
            &session_start(&format!("first_session = {first_session}\n"), "grade = 3\n"),
            &INTRO.to_string(),
        );
        let root = temp.path().join(first_session);
        let local = replay_release(&root, &start, &release(&root)).unwrap();
        let (id, _) = local.replay.unwrap();
        let character = local
            .runtime
            .block_on(local.server.storage().load_character(id).unwrap())
            .unwrap()
            .unwrap();
        let later = first_session == "false";
        assert_eq!(
            character.state.events.quests.get(&INTRO).map(|record| (
                record.status,
                record.step,
                record.completions
            )),
            later.then_some((cs_storage::QuestStatus::Active, 1, 0)),
            "{first_session}"
        );
        let (records, updates) = enter_own_character(&local);
        let listed = records
            .iter()
            .filter(|record| record.quest == INTRO)
            .map(|record| (record.status, record.step))
            .collect::<Vec<_>>();
        if later {
            assert_eq!(listed, [(cs_proto::QuestStatus::Active, 1)]);
        } else {
            assert!(listed.is_empty(), "{listed:?}");
        }
        assert!(
            updates.iter().all(|update| update.record.quest != INTRO),
            "{updates:?}"
        );
        let content = local.content();
        let quest = content.tables["quests"].get(KeyRef::U32(INTRO)).unwrap();
        assert!(
            matches!(quest.get("auto_offer"), Some(Value::Enum { name: "none", .. })),
            "{:?}",
            quest.get("auto_offer")
        );
        assert_eq!(quest.get("title"), Some(Value::Text("test.quest")));
        assert!(content.tables["quest_scripts"].get(KeyRef::U32(INTRO)).is_none());
        let note = "session.start.quests_held quest 91: the replay's server neither starts nor completes it \
                    (auto_offer start held as none, its quest_scripts row dropped) (Q-2002): no quest state";
        assert!(local.notes.iter().any(|line| line == note), "{:?}", local.notes);
        assert!(local.release_hash.is_some());
        assert!(local.client_release.is_some());
        local.shutdown().unwrap();
    }
}

/// Q-2228 (REF-035): a held quest the start lists keeps the listed state; only an unlisted one is seeded active.
#[test]
fn q2228_a_listed_held_quest_keeps_its_listed_state() {
    let temp = tempfile::tempdir().unwrap();
    let start = holding(
        &session_start(
            &format!("quests = [{{ id = {INTRO}, state = 2 }}]\n"),
            "grade = 3\n",
        ),
        &INTRO.to_string(),
    );
    let local = replay(temp.path(), &start).unwrap();
    let (id, _) = local.replay.unwrap();
    let character = local
        .runtime
        .block_on(local.server.storage().load_character(id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        character
            .state
            .events
            .quests
            .get(&INTRO)
            .map(|record| (record.status, record.completions)),
        Some((cs_storage::QuestStatus::Done, 1))
    );
    local.shutdown().unwrap();
}

/// Q-2002 (REF-035): the seeding of a character past its first session marks done the first-login quests but the
/// held ones.
#[test]
fn q2002_first_login_seeding_skips_a_held_quest() {
    let temp = tempfile::tempdir().unwrap();
    let local = replay(temp.path(), &session_start("", "grade = 3\n")).unwrap();
    assert_eq!(first_login_quests(local.content(), &[]), [INTRO]);
    assert_eq!(first_login_quests(local.content(), &[7]), [INTRO]);
    assert!(first_login_quests(local.content(), &[INTRO]).is_empty());
    local.shutdown().unwrap();
}

/// Q-2002 (REF-035): a held quest the release's `quests` table lacks is a setup error naming it.
#[test]
fn q2002_a_held_quest_the_release_lacks_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let start = holding(&session_start("", "grade = 3\n"), "92");
    let error = replay(temp.path(), &start)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert_eq!(
        error,
        "session.start.quests_held: quest 92 is no row of the release's quests table (Q-2002)"
    );
}

/// Q-2054 (REF-020A): a placed npc's or monster's `hp_fraction` is the replay server's to apply
/// (`set_npc_hp_fraction_for_test`): the character's client sees the NPC at that share of its maximum (25 of 50 HP is
/// 50%; 0.01 of 50 rounds down to at least 1 HP, 2%). A monster's `loot` (`set_npc_loot_for_test`) is taken at the
/// spawn without a refusal (what it drops is the server's, tested there), and `table` and full HP call nothing.
#[test]
fn q2054_placed_hp_fraction_and_loot_go_to_the_replay_server() {
    let temp = tempfile::tempdir().unwrap();
    // A placement in the start makes the replay load the zone's terrain, which a spawn stands on.
    let local = hook_replay(temp.path(), &placement_start(&near("hunter", "Hunter"), "")).unwrap();
    let mut own = Own::enter(&local);
    let mut placed = BTreeMap::new();
    for (id, ground, hp_fraction, loot) in [
        ("half", [6.0, 4.0], Some(0.5), None),
        ("low", [4.0, 6.0], Some(0.01), Some(Loot::None)),
        ("chest", [6.0, 6.0], None, Some(Loot::Chest)),
        ("table", [6.0, 5.0], Some(1.0), Some(Loot::Table)),
    ] {
        let placement = Placement {
            hp_fraction,
            loot,
            ..npc_at(id, PlacementKind::Monster, 2, ground)
        };
        let npc = local.spawn(&placement, [5.0, 0.0, 5.0], 0.0).unwrap();
        placed.insert(npc.id, id);
    }
    // The last HP the character's client was told for each: its spawn, then any state change after it.
    let mut seen = BTreeMap::new();
    for message in own.during(&local, Duration::from_secs(2)) {
        let (id, hp_pct) = match message {
            ServerMessage::EntitySpawn(spawn) => (spawn.id, spawn.hp_pct),
            ServerMessage::EntityState(state) => (state.id, state.hp_pct),
            _ => continue,
        };
        if let Some(name) = placed.get(&id) {
            seen.insert(*name, hp_pct);
        }
    }
    assert_eq!(
        seen,
        BTreeMap::from([("chest", 100), ("half", 50), ("low", 2), ("table", 100)])
    );
    local.shutdown().unwrap();
}

/// Q-2066: `war.start_last_winner` is written into a `profile/war.toml`'s `[war]` table, added when the file has none,
/// beside the file's other values; a value the file holds is replaced; and a file whose `war` is the `[[war]]` array
/// of definitions gets the key at its root.
#[test]
fn q2066_start_last_winner_is_written_into_the_war_profile() {
    let written = |text: &str| {
        let mut doc: toml::Table = toml::from_str(text).unwrap();
        set_start_last_winner(&mut doc, 2);
        doc
    };
    let expected = |text: &str| toml::from_str::<toml::Table>(text).unwrap();
    assert_eq!(written(""), expected("[war]\nstart_last_winner = 2\n"));
    assert_eq!(
        written("[arena]\nzone = 4\n"),
        expected("[arena]\nzone = 4\n[war]\nstart_last_winner = 2\n")
    );
    assert_eq!(
        written("[war]\nresults_kept = 100\nnotice_kind = 'war'\n[duel]\nrange = 9\n"),
        expected(
            "[war]\nresults_kept = 100\nnotice_kind = 'war'\nstart_last_winner = 2\n[duel]\nrange = 9\n"
        )
    );
    assert_eq!(
        written("[war]\nstart_last_winner = 1\nresults_kept = 100\n"),
        expected("[war]\nstart_last_winner = 2\nresults_kept = 100\n")
    );
    assert_eq!(
        written("start_last_winner = 0\n"),
        expected("start_last_winner = 2\n")
    );
    assert_eq!(
        written("[[war]]\nid = 5\nname = 'war.event'\nzones = [2]\n"),
        expected("start_last_winner = 2\n[[war]]\nid = 5\nname = 'war.event'\nzones = [2]\n")
    );
}

/// The `CharacterList` the replay's server sends the capture's own account after its world ticket.
fn listed(local: &Embedded) -> cs_proto::CharacterList {
    let endpoint = &local.endpoint;
    let pin = STANDARD.encode(endpoint.pin.unwrap());
    let tls = cs_bot::BotTls::pinned(&[&pin]).unwrap();
    let realm = endpoint.realm.as_deref().unwrap();
    let secret = endpoint.password.as_deref().unwrap();
    let hello = |role| cs_bot::Bot::hello_request("capture", cs_proto::Platform::Other, realm, role);
    local.runtime.block_on(async {
        let login_addr = local.server.login_addr().unwrap();
        let mut login = cs_bot::Bot::connect(login_addr, "127.0.0.1", tls.clone())
            .await
            .unwrap();
        login.hello(hello(cs_proto::Role::Login)).await.unwrap().unwrap();
        login.login(&local.account_name, secret).await.unwrap().unwrap();
        let ticket = login.select_server(local.world).await.unwrap();
        let world_addr = local.server.world_addr(local.world).unwrap();
        let mut bot = cs_bot::Bot::connect(world_addr, "127.0.0.1", tls).await.unwrap();
        bot.hello(hello(cs_proto::Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap()
    })
}

/// Q-2064, Q-2066 (REF-035, SES-011): the replay's server for a shared-setup recording starts with
/// `war.start_last_winner = 2`, so its `CharacterList` names nation 2 as the last war winner, and a setup note says
/// so; another recording's server keeps the release's 0. A start's own `[server]` value for the key is used instead.
/// A shared-setup recording on a release with no `profile/war.toml` replays with the release's winner and a note.
#[test]
fn q2066_a_shared_setup_replays_server_lists_last_winner_2() {
    const STEPS: &str = "[[step]]\nt = 0\naction = 'mark'\nname = 'image'\n";
    const SHARED: &str = "setup = 'shared'\n";
    const NOTE: &str = "war.start_last_winner = 2 (was 0) in profile/war.toml: the shared setup's last war winner (Q-2066, REF-035)";
    let temp = tempfile::tempdir().unwrap();
    let start = war_start("");
    // The release's wars as an array of definitions, so the key goes at the file's root.
    let wars = [(
        "profile/war.toml",
        "[[war]]\nid = 5\nname = 'war.event'\nkind = 'event'\nzones = [2]\n",
    )];
    for (name, setup, winner) in [("other", "", 0), ("shared", SHARED, 2)] {
        let root = temp.path().join(name);
        let package = release(&root.join("content"), None, "per_level", &wars, &[]);
        let local = replay_release_capture(&root, &start, &package, STEPS, setup).unwrap();
        assert_eq!(listed(&local).last_winner, winner, "{name}");
        assert_eq!(
            local.notes.iter().any(|line| line == NOTE),
            winner == 2,
            "{name}: {:?}",
            local.notes
        );
        assert_eq!(local.release_hash.is_some(), winner == 2, "{name}");
        local.shutdown().unwrap();
    }

    // A release whose `[war]` table sets the key: the start's own value is used, as any `[server]` value is.
    let root = temp.path().join("explicit");
    let package = release(
        &root.join("content"),
        None,
        "per_level",
        &[("profile/war.toml", "[war]\nstart_last_winner = 0\n")],
        &[],
    );
    let explicit = format!(
        "[session.start.server]\n\"war.start_last_winner\" = 1\nserver_notes = 'a fixture note'\n{start}"
    );
    let local = replay_release_capture(&root, &explicit, &package, STEPS, SHARED).unwrap();
    assert_eq!(listed(&local).last_winner, 1);
    assert!(
        !local.notes.iter().any(|line| line.contains("Q-2066")),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();

    let root = temp.path().join("absent");
    let package = release(&root.join("content"), None, "per_level", &[], &[]);
    let local = replay_release_capture(&root, &start, &package, STEPS, SHARED).unwrap();
    assert_eq!(listed(&local).last_winner, 0);
    assert_eq!(
        local
            .notes
            .iter()
            .filter(|line| line.contains("Q-2066"))
            .collect::<Vec<_>>(),
        [
            "war.start_last_winner: the release has no profile/war.toml, so the replay's server lists the release's \
             last war winner, not the shared setup's 2 (Q-2066, REF-035)"
        ],
    );
    local.shutdown().unwrap();
}

/// Q-2210: a zone 1 server file holding `objects` (its `[[object]]` entries after the start point).
fn object_zone(objects: &str) -> String {
    format!("format = 1\nstart = {{ position = [7.0, 0.25, 7.0], heading = 0.0 }}\n{objects}")
}

/// Q-2210: a zone `[[object]]` entry of `service` and `nation` with `event_id` at `[x, 0, z]`.
fn zone_object(event_id: u32, service: &str, nation: u8, [x, z]: [f32; 2]) -> String {
    format!(
        "[[object]]\nevent_id = {event_id}\nposition = [{x:?}, 0.0, {z:?}]\nservice = '{service}'\nnation = {nation}\n"
    )
}

/// Q-2210: two warp objects of nation 1, the farther first and with the lower event id, and a nearer one of nation
/// 2, around the character's start at [5, 0, 5].
fn two_gates_and_another_nation() -> String {
    [
        zone_object(20, "warp", 1, [5.0, 30.0]),
        zone_object(31, "warp", 1, [12.0, 5.0]),
        zone_object(40, "warp", 2, [6.0, 5.0]),
    ]
    .concat()
}

/// Q-2210: an `object` placement `gate` of `service` with the `nation` line `nation` (empty for none).
fn gate_placement(service: &str, nation: &str) -> String {
    format!("[[session.start.placements]]\nid = 'gate'\nkind = 'object'\nservice = '{service}'\n{nation}\n")
}

/// REF-020A (Q-2210): of a zone's placed objects, the one with the placement's service and nation nearest the
/// character's start on the ground, ties to the lower event id; none when no object has both.
#[test]
fn ref_020a_q2210_nearest_object_matches_service_and_nation() {
    use cs_formats::zone_server::{ObjectService, ZoneServer};
    let zone = ZoneServer::from_slice(object_zone(&two_gates_and_another_nation()).as_bytes()).unwrap();
    let start = [5.0, 0.0, 5.0];
    let chosen = |service, nation, start| nearest_object(&zone.objects, service, nation, start);
    assert_eq!(
        chosen(ObjectService::Warp, 1, start),
        Some(ZoneObject {
            event_id: 31,
            position: [12.0, 0.0, 5.0]
        })
    );
    assert_eq!(
        chosen(ObjectService::Warp, 2, start).map(|o| o.event_id),
        Some(40)
    );
    // From the far side the other gate of nation 1 is nearer; the height does not count.
    assert_eq!(
        chosen(ObjectService::Warp, 1, [5.0, 90.0, 28.0]).map(|o| o.event_id),
        Some(20)
    );
    assert_eq!(chosen(ObjectService::Warp, 0, start), None);
    assert_eq!(chosen(ObjectService::Bind, 1, start), None);
    // Two at one distance: the lower event id.
    let tied = ZoneServer::from_slice(
        object_zone(
            &[
                zone_object(9, "warp", 1, [5.0, 9.0]),
                zone_object(8, "warp", 1, [5.0, 1.0]),
            ]
            .concat(),
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(
        nearest_object(&tied.objects, ObjectService::Warp, 1, start).map(|o| o.event_id),
        Some(8)
    );
}

/// REF-020A (Q-2210): the replay names each `object` placement's zone object before the character logs in, the
/// start zone's object with its service and nation nearest the character's start, spawns nothing for it and notes
/// the object chosen; a nation left out is 0 (none).
#[test]
fn ref_020a_q2210_object_placement_names_the_nearest_zone_object() {
    let temp = tempfile::tempdir().unwrap();
    let zone = object_zone(&two_gates_and_another_nation());
    let local = replay_files(
        &temp.path().join("gate"),
        &placement_start(&gate_placement("warp", "nation = 1"), ""),
        (None, "per_level"),
        &[("zones/synthetic.cszsrv", &zone)],
    )
    .unwrap();
    assert_eq!(
        local.objects.get("gate"),
        Some(&ZoneObject {
            event_id: 31,
            position: [12.0, 0.0, 5.0]
        })
    );
    assert!(local.players.is_empty() && local.npcs.is_empty());
    assert!(
        local.notes.iter().any(|note| note
            == "object placement \"gate\": zone 1's warp object of nation 1 nearest the character's start is event \
                id 31 at [12, 0, 5]; its steps act where CS draws that object's shape, with no selecting click \
                (Q-2210)"),
        "{:?}",
        local.notes
    );
    local.shutdown().unwrap();

    let zone = object_zone(&format!(
        "{}{}",
        two_gates_and_another_nation(),
        zone_object(50, "warp", 0, [9.0, 9.0])
    ));
    let local = replay_files(
        &temp.path().join("none"),
        &placement_start(&gate_placement("warp", ""), ""),
        (None, "per_level"),
        &[("zones/synthetic.cszsrv", &zone)],
    )
    .unwrap();
    assert_eq!(local.objects.get("gate").map(|object| object.event_id), Some(50));
    local.shutdown().unwrap();
}

/// REF-020A (Q-2210): a placement whose service and nation no object of the start zone has is a missing prerequisite
/// naming them; a nation name the release has no nation of is a setup error.
#[test]
fn ref_020a_q2210_object_placement_without_a_match_is_a_missing_prerequisite() {
    let temp = tempfile::tempdir().unwrap();
    let zone = object_zone(&two_gates_and_another_nation());
    for (case, placement) in [
        ("nation", gate_placement("warp", "nation = 3")),
        ("none", gate_placement("warp", "")),
        ("service", gate_placement("bind", "nation = 1")),
    ] {
        let error = replay_files(
            &temp.path().join(case),
            &placement_start(&placement, ""),
            (None, "per_level"),
            &[("zones/synthetic.cszsrv", &zone)],
        )
        .err()
        .unwrap_or_else(|| panic!("{case}: the placement must be refused"));
        assert!(error.is::<PrerequisiteMissing>(), "{case}: {error}");
        let (service, nation) = match case {
            "nation" => ("warp", 3),
            "none" => ("warp", 0),
            _ => ("bind", 1),
        };
        assert_eq!(
            error.to_string(),
            format!(
                "prerequisite missing: object placement \"gate\": zone 1 has no placed object with service \
                 \"{service}\" and nation {nation} (Q-2210)"
            ),
            "{case}"
        );
    }
    let error = replay_files(
        &temp.path().join("named"),
        &placement_start(&gate_placement("warp", "nation = 'Nowhere'"), ""),
        (None, "per_level"),
        &[("zones/synthetic.cszsrv", &zone)],
    )
    .err()
    .unwrap();
    assert!(!error.is::<PrerequisiteMissing>(), "{error}");
    assert_eq!(
        error.to_string(),
        "object placement \"gate\": the release has no nation \"Nowhere\" (Q-2210)"
    );
}

/// Q-1871 (REF-030, INP-101): a replay start in the `behind` view keeps it through entry and the frames after it, also
/// when its steps enter the world from character selection, so the pose is set before the first world frame: the
/// camera follows the start heading, and the character's remembered `state.camera_view` (the profile's start view,
/// `orbit`) is neither restored over the pose nor overwritten by it.
#[test]
#[cfg(feature = "gpu")]
fn q1871_behind_pose_keeps_its_view_after_entry_without_saving_it() {
    use cs_engine::scene::camera::Camera as SceneCamera;

    use crate::world::camera::View;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // The client draws the zone, so the release carries the synthetic package's models, textures and environment.
    let drawn: Vec<_> = cs_testdata::build_files()
        .unwrap()
        .into_iter()
        .filter(|(id, _)| {
            ["characters/", "textures/", "meshes/", "shapes/", "environment/"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        })
        .collect();
    let drawn: Vec<_> = drawn
        .iter()
        .map(|(id, bytes)| (id.as_str(), bytes.as_slice()))
        .collect();
    let release = release(&root.join("content"), None, "per_level", &[], &drawn);
    let folder = root.join("hud/setup");
    fs::create_dir_all(&folder).unwrap();
    let start = CHARACTER.replace("heading = 0", "heading = 90");
    fs::write(
        folder.join("start.toml"),
        format!(
            "[session.start]\nscreen = 'character_select'\ncamera = {{ view = 'behind', pitch = 0 }}\n{start}"
        ),
    )
    .unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[[step]]\nt = 0.1\naction = 'key'\nname = 'Enter'\n[[step]]\nt = 1\naction = 'arrive'\nwhat = 'world'\n\
         [[step]]\nt = 1.5\naction = 'mark'\nname = 'image'\n",
    )
    .unwrap();
    let capture: cs_engine::capture::model::Capture =
        toml::from_str("kind = 'screenshot'\nviewport = { width = 1024, height = 768 }\n").unwrap();
    let recording =
        Recording::read_sidecars(&folder, capture, "setup".into(), Some("image.png".into()), vec![]).unwrap();
    let source = Content::open(&release).unwrap();
    let local = Embedded::start(&recording, &source, &release, root).unwrap();
    let gpu = cs_render::GpuDevice::headless().unwrap();
    let mut live = super::super::live::Live::open(
        &recording,
        source,
        super::super::Target::Embedded(&local),
        root,
        &gpu,
        false,
    )
    .unwrap();
    live.drive(&recording, None, None).unwrap();
    for _ in 0..30 {
        live.step().unwrap();
    }

    let front = &live.front;
    let controls = front.world_controls.as_ref().unwrap();
    assert_eq!(controls.camera.view(), View::Behind);
    let mut camera = SceneCamera::default();
    controls.build_camera_view(&front.content.profile, None, &mut camera);
    let heading = super::super::start::clockwise_radians(90.0);
    assert!(
        cs_world::movement::angle_delta(controls.mover.heading, heading).abs() < 0.01,
        "{}",
        controls.mover.heading
    );
    assert!(
        cs_world::movement::angle_delta(camera.yaw, heading).abs() < 1e-3,
        "camera yaw {} for heading {heading}",
        camera.yaw
    );
    assert_eq!(
        front
            .current_setting("state.camera_view")
            .and_then(toml::Value::as_str),
        Some("orbit")
    );
    drop(live);
    local.shutdown().unwrap();
}

/// TST-050 (Q-2324), REF-020A (Q-2349): the fight release of the played-sequence tests: the exit fight's zone and
/// monsters with the drawn test assets, and the own figure taking its weapon stance while a hostile one is selected
/// (`entities.stance_when = "hostile_target"`).
#[cfg(feature = "gpu")]
fn fight_release(root: &Path) -> std::path::PathBuf {
    let drawn: Vec<_> = cs_testdata::build_files()
        .unwrap()
        .into_iter()
        .filter(|(id, _)| {
            ["characters/", "textures/", "meshes/", "shapes/", "environment/"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        })
        .collect();
    // The synthetic player look (`looks/1.cschr`), so the own figure has a model and its animation.
    let looks = root.join("looks-source");
    cs_testdata::generate_with_looks(&looks).unwrap();
    let mut looked = Vec::new();
    for id in ["tables/looks.toml", "tables/effects.toml"] {
        looked.push((id.to_owned(), fs::read(looks.join(id)).unwrap()));
    }
    // A profile with no `races` table gives race 1 look 0: the synthetic player is that look here.
    let table = String::from_utf8(looked[0].1.clone()).unwrap();
    looked[0].1 = table.replacen("id = 1\n", "id = 0\n", 1).into_bytes();
    let mut folders = vec![looks.join("looks")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let id = path
                    .strip_prefix(&looks)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                looked.push((id, fs::read(&path).unwrap()));
            }
        }
    }
    fixture::release_with_roles(
        &root.join("content"),
        |files| {
            fixture::add_exit_fight(files);
            files.extend(drawn);
            files.extend(looked);
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            let text = String::from_utf8(std::mem::take(manifest)).unwrap();
            let edited = text.replacen("values = ['looks',", "values = ['looks', 'entities',", 1);
            assert_ne!(edited, text, "the fight profile lists its value groups");
            *manifest = edited.into_bytes();
            files.insert(
                cs_profile::engine::entities::FILE.into(),
                b"stance_when = 'hostile_target'\n".to_vec(),
            );
            // The weapon stance is a clip of its own, which the base action blends into.
            files.insert(
                "profile/entities/bindings.toml".into(),
                b"[[binding]]\nkind = ['player']\naction = 'stance_idle'\nclips = ['upper_wave']\n".to_vec(),
            );
        },
        &BTreeMap::new(),
    );
    root.join("content/channels/live.release")
}

/// The fight sequences' start: a level 2 warrior at the zone's start and a `peaceful` monster `id` 0.4 m ahead.
/// Template 2 is aggressive and its strike kills the character: held, it never strikes.
#[cfg(feature = "gpu")]
fn fight_start(id: &str, extra: &str) -> String {
    format!(
        "[session.start.character]\nrace = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [12, 0, 12]\nheading = 0\n\
         [[session.start.placements]]\nid = '{id}'\nkind = 'monster'\ntemplate = 2\nahead = 0.4\npeaceful = true\n\
         {extra}"
    )
}

/// TST-050, TST-051 (Q-2324): `--run-sequences` over a synthetic root plays its sequence on the embedded server: the
/// character targets a `peaceful` monster (one the fight rules give a killing strike) and turns auto-attack on, and
/// over the next 10 s the monster never strikes back while the character's swings land. CS's event line is written in
/// the reference form; against a reference run without those events the row fails, and against a copy of CS's own line it
/// passes. Here the monster is not the start's `target`, so a step selects it (`Z`) before `R`.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_run_sequences_plays_a_peaceful_fight_and_compares_its_event_line() {
    peaceful_fight(
        &fight_start("mob", ""),
        "[[step]]\nt = 0.5\naction = 'key'\nname = 'Z'\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
        1,
    );
}

/// REF-020A (Q-2349): the same fight with the monster as the played start's `target`: it begins selected, so `R`
/// alone starts the fight, with no selecting step.
#[test]
#[cfg(feature = "gpu")]
fn ref_020a_a_played_fight_needs_no_selecting_step() {
    peaceful_fight(
        &fight_start("target", ""),
        "[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
        0,
    );
}

/// Plays the fight of `start` and `steps` (auto-attack's key being step `attack`) through `--run-sequences` and checks
/// its line and verdicts (see [`tst_050_run_sequences_plays_a_peaceful_fight_and_compares_its_event_line`]).
#[cfg(feature = "gpu")]
fn peaceful_fight(start: &str, steps: &str, attack: usize) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = fight_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/attack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-attack'\nline = 'warrior'\ncase = 'auto-attack alone'\ninterrupter = 'none'\n\
         during = 'swing'\nmoment = 'none'\nview = 'follow'\nsequence = 'attack'\nwindow = [0.0, 11.0]\n",
    )
    .unwrap();
    fs::write(folder.join("start.toml"), start).unwrap();
    fs::write(
        folder.join("steps.toml"),
        format!("[session]\nrate = 30\ntail = 10\n{steps}"),
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let out = root.join("report");
    let passed = super::super::sequence::run(&sequences, &release, &out, None).unwrap();
    let written = out.join("warrior/attack/events.toml");
    let line = super::super::sequence::events::EventFile::read(&written).unwrap();
    let events = &line.runs[0].events;
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "attack_on" && event.step == Some(attack)),
        "{kinds:?}"
    );
    assert!(kinds.contains(&"damage") || kinds.contains(&"miss"), "{kinds:?}");
    assert!(
        !kinds.contains(&"hp_lost"),
        "the peaceful monster struck: {kinds:?}"
    );
    // TST-051A: each end of CS's actions carries the end of its blend, at or after its own frame.
    assert!(
        events
            .iter()
            .filter(|event| event.kind == "action_end")
            .all(|event| event.until.is_some_and(|until| until >= event.t)),
        "{events:?}"
    );
    // TST-051A: the saved line compared again, nothing played, gives the same verdict.
    let again = super::super::sequence::compare_again(&sequences, &out, &root.join("again"), None).unwrap();
    assert_eq!(again, passed);
    assert!(!passed, "CS's events are extra against the empty reference run");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["rows"][0]["status"], "fail");
    assert_eq!(report["rows"][0]["outcome"]["differences"][0]["kind"], "extra");

    fs::copy(&written, folder.join("events.toml")).unwrap();
    let again = root.join("again");
    assert!(super::super::sequence::run(&sequences, &release, &again, Some("warrior-attack")).unwrap());
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(again.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["rows"][0]["status"], "pass", "{report}");
    assert!(
        fs::read_to_string(again.join("summary.txt"))
            .unwrap()
            .contains("PASS warrior-attack")
    );
}

/// TST-050: `--run-sequences --frames 0.5` writes, for a played sequence, the frame CS shows every 0.5 s of script
/// time to the play's end and the one 0.1 s after its step, as `<report>/<line>/<sequence>/frames/<t>.png`.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_frames_writes_the_frame_every_so_often_and_after_each_step() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = fight_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/attack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-attack'\nline = 'warrior'\ncase = 'auto-attack alone'\ninterrupter = 'none'\n\
         during = 'swing'\nmoment = 'none'\nview = 'follow'\nsequence = 'attack'\nwindow = [0.0, 2.0]\n",
    )
    .unwrap();
    fs::write(folder.join("start.toml"), fight_start("target", "")).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\ntail = 1\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let out = root.join("report");
    super::super::sequence::run_with_frames(&sequences, &release, &out, None, Some(0.5)).unwrap();
    let mut written: Vec<_> = fs::read_dir(out.join("warrior/attack/frames"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    written.sort();
    assert_eq!(
        written,
        [
            "0.000.png",
            "0.500.png",
            "1.000.png",
            "1.100.png",
            "1.500.png",
            "2.000.png"
        ]
    );
    // Without `--frames` nothing is written.
    let plain = root.join("plain");
    super::super::sequence::run(&sequences, &release, &plain, None).unwrap();
    assert!(!plain.join("warrior/attack/frames").exists());
}

/// TST-050: a played sequence draws every frame whether or not `--frames` is given, so writing the frame dump leaves
/// the event line as it is: the same fight played with and without `--frames 0.2` records the same events.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_the_event_line_is_the_same_with_and_without_frames() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = fight_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/attack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-attack'\nline = 'warrior'\ncase = 'auto-attack alone'\ninterrupter = 'none'\n\
         during = 'swing'\nmoment = 'none'\nview = 'follow'\nsequence = 'attack'\nwindow = [0.0, 4.0]\n",
    )
    .unwrap();
    fs::write(folder.join("start.toml"), fight_start("target", "")).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\ntail = 3\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let line = |out: &Path| {
        super::super::sequence::events::EventFile::read(&out.join("warrior/attack/events.toml"))
            .unwrap()
            .runs
            .remove(0)
            .events
    };
    let plain = root.join("plain");
    super::super::sequence::run(&sequences, &release, &plain, None).unwrap();
    let dumped = root.join("dumped");
    super::super::sequence::run_with_frames(&sequences, &release, &dumped, None, Some(0.2)).unwrap();
    let played = line(&plain);
    assert!(
        played.iter().any(|event| event.kind == "action_start"),
        "{played:?}"
    );
    assert_eq!(line(&dumped), played);
    assert!(dumped.join("warrior/attack/frames/0.000.png").is_file());
}

/// TST-051A item 1 (Q-2539): in a played sequence the frame at a step's time takes it: `R` at exactly 1 s, on a frame
/// of the 30 a second, turns auto-attack on on the frame at 1 s, not the next one (1.033 s), and the swing starts on
/// the frame after it (1.033 s, not 1.067 s). Both events name the step.
#[test]
#[cfg(feature = "gpu")]
fn tst_051a_q_2539_a_played_key_acts_on_the_frame_at_its_time() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = fight_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/attack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-attack'\nline = 'warrior'\ncase = 'auto-attack alone'\ninterrupter = 'none'\n\
         during = 'swing'\nmoment = 'none'\nview = 'follow'\nsequence = 'attack'\nwindow = [0.0, 2.0]\n",
    )
    .unwrap();
    fs::write(folder.join("start.toml"), fight_start("target", "")).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\ntail = 1\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let out = root.join("report");
    super::super::sequence::run(&sequences, &release, &out, None).unwrap();
    let events = super::super::sequence::events::EventFile::read(&out.join("warrior/attack/events.toml"))
        .unwrap()
        .runs
        .remove(0)
        .events;
    let first = |kind: &str| {
        events
            .iter()
            .find(|event| event.kind == kind)
            .map(|event| (event.t, event.step))
            .unwrap_or_else(|| panic!("no {kind}: {events:?}"))
    };
    // The event file writes times to 3 decimals.
    for (kind, at) in [("attack_on", 1.0), ("action_start", 1.0 + 1.0 / 30.0)] {
        let (t, step) = first(kind);
        assert!((t - at).abs() < 1e-3, "{kind} at {t}: {events:?}");
        assert_eq!(step, Some(0), "{kind}: {events:?}");
    }
}

/// TST-050: a played sequence whose last step is `R` held 3 s from 1.0, with a 1.5 s tail, runs and writes frames to
/// the release plus the tail (5.5 s), not to the press plus the tail (2.5 s): the fight's events after the release
/// at 4.0 are recorded, and the frames go on to 5.5.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_a_held_last_key_plays_its_tail_after_the_release() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = fight_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/attack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-attack'\nline = 'warrior'\ncase = 'auto-attack held'\ninterrupter = 'none'\n\
         during = 'swing'\nmoment = 'none'\nview = 'follow'\nsequence = 'attack'\nwindow = [0.0, 5.5]\n",
    )
    .unwrap();
    fs::write(folder.join("start.toml"), fight_start("target", "")).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\ntail = 1.5\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\nhold = 3.0\n",
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let out = root.join("report");
    super::super::sequence::run_with_frames(&sequences, &release, &out, None, Some(0.5)).unwrap();
    let events = super::super::sequence::events::EventFile::read(&out.join("warrior/attack/events.toml"))
        .unwrap()
        .runs
        .remove(0)
        .events;
    assert!(
        events.iter().any(|event| event.t > 4.0 + 0.05),
        "no event after the release at 4.0: {events:?}"
    );
    let frames = out.join("warrior/attack/frames");
    for name in ["4.500.png", "5.000.png", "5.500.png"] {
        assert!(frames.join(name).is_file(), "no frame {name}");
    }
}

/// What the client shows on a played start's first frame: the selection, whether auto-attack is on, the message
/// lines, the own figure's base action, and whether its main controller still blends. (The fight release has no HUD
/// layouts, so there is no target bar window to read.)
#[cfg(feature = "gpu")]
#[derive(Debug, PartialEq)]
struct FirstFrame {
    selected: Option<cs_world::entities::Kind>,
    auto_attack: bool,
    lines: Vec<String>,
    base: Option<&'static str>,
    blending: bool,
}

/// Opens the played start `start` (a sequence folder read as `--run-sequences` reads it) on the fight release and
/// reads its first frame.
#[cfg(feature = "gpu")]
fn first_frame(root: &Path, release: &Path, start: &str) -> FirstFrame {
    let folder = root.join(format!("warrior/{}", root.read_dir().unwrap().count()));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("start.toml"), start).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
    )
    .unwrap();
    let (recording, _) = Recording::read_sequence(&folder, "warrior-first".into()).unwrap();
    let source = Content::open(release).unwrap();
    let local = Embedded::start(&recording, &source, release, root).unwrap();
    let source = match &local.client_release {
        Some(copy) => Content::open(copy).unwrap(),
        None => source,
    };
    let gpu = cs_render::GpuDevice::headless().unwrap();
    let mut live = super::super::live::Live::open(
        &recording,
        source,
        super::super::Target::Embedded(&local),
        root,
        &gpu,
        false,
    )
    .unwrap();
    // The frame at t = 0.
    live.step().unwrap();
    let front = &live.front;
    let store = front.world_entities().unwrap();
    let own = store.own_entity().unwrap();
    let frame = FirstFrame {
        selected: match front.world_target() {
            Some(crate::world::pick::Selection::Entity(id)) => store.get(id).map(|entity| entity.kind),
            _ => None,
        },
        auto_attack: front.world_auto_attack(),
        lines: front
            .hud()
            .map(|hud| hud.lines().iter().map(|line| line.text.clone()).collect())
            .unwrap_or_default(),
        base: own.animation_layers().0,
        blending: live
            .renderer
            .scene
            .session_main(own.id)
            .is_some_and(|main| main.blend.is_some()),
    };
    drop(live);
    local.shutdown().unwrap();
    frame
}

/// REF-020A (Q-2349): a played start's monster `target` is the character's selection on its first frame, as if it
/// had been picked: the target bar shows, auto-attack stays off, no message line comes of it, and the character
/// stands in its weapon stance with no blend left. With `selected = false` nothing is selected and the character
/// stands at peace.
#[test]
#[cfg(feature = "gpu")]
fn ref_020a_a_played_start_begins_with_its_target_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let release = fight_release(temp.path());
    let selected = first_frame(&root, &release, &fight_start("target", ""));
    let unselected = first_frame(&root, &release, &fight_start("target", "selected = false\n"));
    assert_eq!(
        unselected,
        FirstFrame {
            selected: None,
            auto_attack: false,
            lines: unselected.lines.clone(),
            base: Some("idle"),
            blending: false,
        }
    );
    assert_eq!(
        selected,
        FirstFrame {
            selected: Some(cs_world::entities::Kind::Monster),
            auto_attack: false,
            lines: unselected.lines.clone(),
            base: Some("stance_idle"),
            blending: false,
        }
    );
}

/// Q-2355 (TST-050): a release whose profile protects a character on entering the world, as well as on a respawn and
/// a zone change.
const PROTECT_ON_ENTRY: (&str, &str) = (
    "profile/respawn.toml",
    "sources = ['start']\nprotect_time = 15.0\nprotect_on = ['respawn', 'enter', 'zone_change']\n",
);

/// Which recording [`protected_on_entry`] replays a start as.
#[derive(Clone, Copy)]
enum EntryStart {
    /// A played sequence's start, read by `read_sequence` (TST-050).
    Played,
    /// A screenshot setup's sidecar start (REF-020A).
    Setup,
    /// A recorded session's start (`kind = "session"`, REF-030), in its `capture.toml`.
    Session,
}

/// Starts the replay's server for `start` on the [`PROTECT_ON_ENTRY`] release, as the recording `kind`'s start, logs
/// the character in, and returns whether the server protects it on entry, with the replay's setup notes.
fn protected_on_entry(start: &str, kind: EntryStart) -> (bool, Vec<String>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = release(&root.join("content"), None, "per_level", &[PROTECT_ON_ENTRY], &[]);
    let source = || Content::open(&release).unwrap();
    let local = match kind {
        EntryStart::Played => {
            let folder = root.join("sequences/warrior/entry");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("start.toml"), start).unwrap();
            fs::write(
                folder.join("steps.toml"),
                "[session]\nrate = 30\n[[step]]\nt = 1.0\naction = 'wait'\n",
            )
            .unwrap();
            let (recording, _) = Recording::read_sequence(&folder, "entry".into()).unwrap();
            assert!(recording.played);
            Embedded::start(&recording, &source(), &release, root).unwrap()
        }
        EntryStart::Setup => replay_release(root, start, &release).unwrap(),
        EntryStart::Session => {
            let folder = root.join("session/entry");
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("capture.toml"),
                format!(
                    "id = \"entry\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                     video = \"frames/frame-%05d.png\"\n{start}"
                ),
            )
            .unwrap();
            fs::write(
                folder.join("checkpoints.csv"),
                "name,t,frame,kind,settle,draw_rate\nafter,1.0,20,still,0,20\n",
            )
            .unwrap();
            fs::write(
                folder.join("steps.toml"),
                "[[step]]\nt = 1.0\naction = 'mark'\nname = 'after'\n",
            )
            .unwrap();
            let recording = Recording::read(&folder, true).unwrap();
            assert!(!recording.played);
            Embedded::start(&recording, &source(), &release, root).unwrap()
        }
    };
    let own = Own::enter(&local);
    let (_, zone) = local.replay.unwrap();
    let state = match local.runtime.block_on(local.server.test_combat(
        local.world,
        zone,
        CombatTestCommand::PlayerVitals(own.entity),
    )) {
        Some(CombatTestReply::PlayerVitals { state, .. }) => state,
        reply => panic!("unexpected reply {reply:?}"),
    };
    let notes = local.notes.clone();
    drop(own);
    local.shutdown().unwrap();
    (
        state & crate::session::messages::state_bits::PROTECTED != 0,
        notes,
    )
}

/// Q-2355 (TST-050): a played start's server drops `enter` from the profile's `respawn.protect_on`, so the character
/// enters unprotected, and the start needs no note of its own for it; the replay's notes say so.
#[test]
fn tst_050_q2355_a_played_start_begins_without_the_protection_on_entry() {
    let (protected, notes) = protected_on_entry(&format!("[session.start]\n{CHARACTER}"), EntryStart::Played);
    assert!(!protected, "{notes:?}");
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("respawn.protect_on = ") && note.ends_with("(Q-2355, Q-2644)")),
        "{notes:?}"
    );
}

/// Q-2355: a played start whose own `[session.start.server]` sets `respawn.protect_on` keeps its value: here the
/// protection on entry stays.
#[test]
fn tst_050_q2355_a_played_start_that_sets_protect_on_keeps_its_own_value() {
    let start = format!(
        "[session.start]\n{CHARACTER}[session.start.server]\n\"respawn.protect_on\" = ['respawn', 'enter']\n\
         server_notes = 'the recorded server protected the character on entry'\n"
    );
    let (protected, notes) = protected_on_entry(&start, EntryStart::Played);
    assert!(protected, "{notes:?}");
    assert!(!notes.iter().any(|note| note.contains("Q-2355")), "{notes:?}");
}

/// Q-2388 (TST-050): a release whose profile frees a missed skill's cooldown, with the skill string its `skills` part
/// requires.
const MISS_RESETS: [(&str, &str); 2] = [
    ("profile/skills.toml", "miss_resets_cooldown = true\n"),
    (
        "strings/en/skills.toml",
        "\"skills.class.offer\" = 'Change class?'\n",
    ),
];

/// Starts the replay's server for the played sequence start `start` on the [`MISS_RESETS`] release, and returns the
/// `skills.miss_resets_cooldown` its loaded profile reads, with the replay's setup notes.
fn played_miss_resets(start: &str) -> (Option<bool>, Vec<String>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = release(&root.join("content"), None, "per_level", &MISS_RESETS, &[]);
    let folder = root.join("sequences/warrior/cooldown");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("start.toml"), start).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\n[[step]]\nt = 1.0\naction = 'wait'\n",
    )
    .unwrap();
    let (recording, _) = Recording::read_sequence(&folder, "cooldown".into()).unwrap();
    assert!(recording.played);
    let source = Content::open(&release).unwrap();
    let local = Embedded::start(&recording, &source, &release, root).unwrap();
    let value = local.content().profile.bool("skills.miss_resets_cooldown");
    let notes = local.notes.clone();
    local.shutdown().unwrap();
    (value, notes)
}

/// Q-2388 (TST-050, MAP-526): a played start's server runs with `skills.miss_resets_cooldown` false, the played
/// default, in place of the release's true, through the replay's copy of the release; the setup notes say so.
#[test]
fn tst_050_q2388_a_played_start_s_server_keeps_a_missed_skill_s_cooldown() {
    let (value, notes) = played_miss_resets(&format!("[session.start]\n{CHARACTER}"));
    assert_eq!(value, Some(false), "{notes:?}");
    assert!(
        notes.iter().any(
            |note| note.starts_with("skills.miss_resets_cooldown = false (was true)")
                && note.ends_with("(Q-2388)")
        ),
        "{notes:?}"
    );
}

/// Q-2388: a played start whose own `[session.start.server]` sets `skills.miss_resets_cooldown` runs with its value.
#[test]
fn tst_050_q2388_a_played_start_s_own_server_value_wins() {
    let start = format!(
        "[session.start]\n{CHARACTER}[session.start.server]\n\"skills.miss_resets_cooldown\" = true\n\
         server_notes = 'the recorded server freed the cooldown of a missed skill'\n"
    );
    let (value, notes) = played_miss_resets(&start);
    assert_eq!(value, Some(true), "{notes:?}");
    assert!(!notes.iter().any(|note| note.contains("Q-2388")), "{notes:?}");
}

/// Q-2644 (REF-020A, REF-030): a recorded session whose recording begins in the world begins without the protection
/// on entry, as a played start does, and so does a setup's start in the world; the replay's notes say so.
#[test]
fn ref_020a_q2644_a_recorded_session_in_the_world_begins_without_the_protection_on_entry() {
    for (start, kind) in [
        (format!("[session.start]\n{CHARACTER}"), EntryStart::Session),
        (
            format!("[session.start]\nscreen = 'world'\n{CHARACTER}"),
            EntryStart::Session,
        ),
        (placement_start("", ""), EntryStart::Setup),
    ] {
        let (protected, notes) = protected_on_entry(&start, kind);
        assert!(!protected, "{start}: {notes:?}");
        assert!(
            notes
                .iter()
                .any(|note| note.starts_with("respawn.protect_on = ") && note.ends_with("(Q-2355, Q-2644)")),
            "{start}: {notes:?}"
        );
    }
}

/// Q-2644: a recorded session whose own `[session.start.server]` sets `respawn.protect_on` keeps its value, and one
/// that starts at character select enters the world in its own steps and keeps the release's protection on entry.
#[test]
fn ref_020a_q2644_a_session_that_sets_protect_on_or_starts_at_select_keeps_the_protection() {
    for start in [
        format!(
            "[session.start]\n{CHARACTER}[session.start.server]\n\"respawn.protect_on\" = ['respawn', 'enter']\n\
             server_notes = 'the recorded server protected the character on entry'\n"
        ),
        format!("[session.start]\nscreen = 'character_select'\n{CHARACTER}"),
    ] {
        let (protected, notes) = protected_on_entry(&start, EntryStart::Session);
        assert!(protected, "{start}: {notes:?}");
        assert!(
            !notes.iter().any(|note| note.contains("Q-2355")),
            "{start}: {notes:?}"
        );
    }
}

/// The text of the played entry release's status warning box and quest pop-up (`hud.fixture.zone`).
#[cfg(feature = "gpu")]
const ENTRY_TEXT: &str = "Practice Field";

/// TST-050 (Q-1005, Q-1745, Q-2136): the release of the played entry tests: the synthetic HUD; an IWN-033 status
/// warning box that holds from entry for a character up to level 2; a quest pop-up the client opens on the entry's
/// quest list (a `greeting` helper message); and the instant self skill 300 (page 0, from level 1), which hot-key
/// slot 1 uses through `Digit1` and whose fire prints its "used" line.
#[cfg(feature = "gpu")]
fn entry_popups_release(root: &Path) -> std::path::PathBuf {
    use cs_formats::layout;

    fixture::release_with_roles(
        &root.join("content"),
        |files| {
            for (id, bytes) in cs_testdata::build_files().unwrap() {
                if ["characters/", "textures/", "meshes/", "shapes/", "environment/"]
                    .iter()
                    .any(|prefix| id.starts_with(prefix))
                {
                    files.insert(id, bytes);
                }
            }
            let settings = cs_testdata::hud::HUD
                .lines()
                .filter(|line| !line.starts_with("exp.bonus_effects") && !line.starts_with("alerts.sounds"))
                .collect::<Vec<_>>()
                .join("\n");
            let hud = cs_testdata::hud::source(&settings, false).unwrap();
            for prefix in ["ui/", "strings/", "profile/", "audio/"] {
                for id in hud.list(prefix).unwrap() {
                    if matches!(
                        id.as_str(),
                        "profile/profile.toml" | "profile/effects.toml" | "profile/front/front.toml"
                    ) {
                        continue;
                    }
                    let bytes = hud.read(&id, cs_profile::MAX_FILE_BYTES).unwrap();
                    match id
                        .strip_prefix("strings/en/")
                        .and_then(|file| file.strip_suffix(".toml"))
                    {
                        Some(file) => {
                            let table = strings::parse_source("en", file, &bytes).unwrap();
                            files.insert(
                                format!("strings/en/{file}.csstr"),
                                strings::write(&table).unwrap(),
                            );
                        }
                        None => {
                            files.insert(id, bytes);
                        }
                    }
                }
            }
            let texture = files["textures/rgba8_nomips.ktx2"].clone();
            for name in [
                "ui/mark.ktx2",
                "ui/gauge.ktx2",
                "ui/unlisted.ktx2",
                "ui/logo-1.ktx2",
                "ui/logo-2.ktx2",
                "ui/logo-3.ktx2",
                "ui/cursor-a.ktx2",
                "ui/click-a.ktx2",
                "ui/cursor-b.ktx2",
                "ui/click-b.ktx2",
                "ui/hud/placeholder.ktx2",
                "ui/hud/map-frame.ktx2",
                "ui/hud/map-button.ktx2",
                "ui/hud/map-slider.ktx2",
                "ui/hud/notice-left.ktx2",
                "ui/hud/notice-right.ktx2",
            ] {
                files.insert(name.into(), texture.clone());
            }
            files.insert(
                "tables/looks.toml".into(),
                b"[[row]]\nid = 1\nlabel = 'Walker'\ncharacter = 'characters/hero/hero.cschr'\nbody = 1\n"
                    .to_vec(),
            );
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            let text = std::str::from_utf8(manifest).unwrap().to_owned();
            let edited = text.replacen("\"logout\"", "\"logout\", \"hud\", \"quests_party_ui\"", 1);
            assert_ne!(edited, text, "the profile lists its value groups");
            *manifest = edited.into_bytes();
            // IWN-033: the status warning box, and the item strings an items file needs.
            files.insert(
                "profile/ui/items.toml".into(),
                b"[iwn.status]\nwarnings = [{ when = 'level <= 2', text = 'hud.fixture.zone', box = true }]\n".to_vec(),
            );
            // NQP: the helper's `greeting`, raised by the entry's quest list, shows in the quest pop-up.
            files.insert(
                "profile/ui/quests_party.toml".into(),
                b"[nqp.popup]\nfade = 0.8\n".to_vec(),
            );
            files.insert(
                "tables/helper_messages.toml".into(),
                b"[[row]]\nid = 1\nevent = 'greeting'\nspeaker = 'popup'\ntext = 'hud.fixture.zone'\ntime = 30.0\n\
                  priority = 1\n"
                    .to_vec(),
            );
            files.insert(
                "ui/m10/quest_popup.cslayout".into(),
                b"format = 1\ndesign_size = [800, 600]\n[root]\nid = 'root'\nkind = 'window'\nrect = [0, 0, 300, 80]\n\
                  [[root.children]]\nid = 'txt_talk'\nkind = 'text'\nrect = [10, 5, 290, 25]\n\
                  font = { role = 'ui', size = 12 }\n"
                    .to_vec(),
            );
            let raw = files.get_mut(layout::registry::ASSET_ID).unwrap();
            let mut registry = toml::from_slice::<toml::Table>(raw).unwrap();
            for (name, asset) in [
                ("quest_popup", "ui/m10/quest_popup.cslayout"),
                ("hotkeys", "ui/hud/inventory.cslayout"),
            ] {
                registry.insert(
                    name.into(),
                    toml::Value::Table(toml::Table::from_iter([
                        ("layout".into(), asset.into()),
                        ("place".into(), "centre".into()),
                    ])),
                );
            }
            *raw = toml::to_string(&registry).unwrap().into_bytes();
            // The instant skill on hot-key slot 1, and its "used" line.
            files.insert(
                "tables/skills.toml".into(),
                b"[[row]]\nid = 300\nname = 'skills.quick_step'\npage = 0\nrequired = 1\naim = 'self'\n\
                  affects = 'self'\n"
                    .to_vec(),
            );
            files
                .get_mut("profile/controls/bindings.toml")
                .unwrap()
                .extend(b"\n[[bind]]\naction = 'hotkey:1'\nkeys = ['Digit1']\n");
            for (namespace, source) in [
                (
                    "items",
                    "\"items.cannot_equip\" = \"Cannot equip\"\n\"items.destroy_confirm\" = \"Destroy?\"\n\
                     \"items.count.quantity\" = \"Quantity\"\n",
                ),
                (
                    "skills",
                    "\"skills.quick_step\" = \"Quick Step\"\n\"skills.messages.using\" = \"{name} used\"\n",
                ),
            ] {
                let table = strings::parse_source("en", namespace, source.as_bytes()).unwrap();
                files.insert(
                    strings::asset_path("en", namespace).unwrap(),
                    strings::write(&table).unwrap(),
                );
            }
        },
        &BTreeMap::from([("tables/helper_messages.cstbl", cs_pack_core::Role::Client)]),
    );
    root.join("content/channels/live.release")
}

/// Plays, through `--run-sequences`, a start on the [`entry_popups_release`] with `first_session` (none when empty)
/// whose one step presses hot-key slot 1's key at t = 0, and returns CS's event line and the sequence's notes.
#[cfg(feature = "gpu")]
fn played_entry(first_session: &str) -> (Vec<super::super::sequence::events::Event>, Vec<String>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let release = entry_popups_release(root);
    let sequences = root.join("sequences");
    let folder = sequences.join("warrior/entry");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        sequences.join("matrix.toml"),
        "[matrix]\nversion = 1\nrecording_delay = 0\n\
         [[row]]\nid = 'warrior-entry'\nline = 'warrior'\nsequence = 'entry'\nwindow = [0.0, 1.0]\n",
    )
    .unwrap();
    fs::write(
        folder.join("start.toml"),
        format!(
            "[session.start]\nhotkeys = [{{ page = 1, slot = 1, skill = 300 }}]\n\
             [session.start.character]\nrace = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [12, 0, 12]\n\
             heading = 0\nskills = [300]\n{first_session}"
        ),
    )
    .unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[session]\nrate = 30\ntail = 1\n[[step]]\nt = 0.0\naction = 'key'\nname = '1'\n",
    )
    .unwrap();
    fs::write(
        folder.join("events.toml"),
        "version = 1\n[[run]]\nframes_missed = 0\nevents = []\n",
    )
    .unwrap();
    let out = root.join("report");
    super::super::sequence::run(&sequences, &release, &out, None).unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
    let sequence = &report["sequences"][0];
    assert!(sequence["error"].is_null(), "{report}");
    let notes = sequence["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note.as_str().unwrap().to_owned())
        .collect();
    let line =
        super::super::sequence::events::EventFile::read(&out.join("warrior/entry/events.toml")).unwrap();
    (line.runs[0].events.clone(), notes)
}

/// TST-050 (Q-1005, Q-1745; REF-020A, REF-030): a played start whose entry opens a status warning box and a quest
/// pop-up has both closed before t = 0, so its first step, a hot-key press at t = 0, uses the learned instant skill
/// of its slot: the line records `skill_used` for the step. The notes name each closed one, at 0.0 s, and the
/// closing gives the event line nothing of its own.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_q1745_a_played_start_closes_its_entry_pop_ups_before_its_first_step() {
    let (events, notes) = played_entry("");
    assert!(
        notes.contains(&format!(
            "closed the status warning box {ENTRY_TEXT:?} shown on entry at 0.0 s (Q-1745)"
        )),
        "{notes:#?}"
    );
    assert!(
        notes.contains(
            &"closed a quest pop-up the release opened on the new character's entry at 0.0 s (Q-1005)"
                .to_owned()
        ),
        "{notes:#?}"
    );
    let kinds: Vec<_> = events
        .iter()
        .map(|event| (event.kind.as_str(), event.step))
        .collect();
    assert!(kinds.contains(&("skill_used", Some(0))), "{kinds:?}\n{notes:#?}");
    assert!(events.iter().all(|event| event.step == Some(0)), "{kinds:?}");
    assert!(
        !notes
            .iter()
            .any(|note| note.contains("taken by an open message box")),
        "{notes:#?}"
    );
}

/// TST-050 (Q-2136): with `first_session = true` the played start keeps the client side's status warning box, while
/// the quest pop-up is still closed before t = 0; the open box takes the hot-key press, so no skill is used, and the
/// hot-key note names the box that took it.
#[test]
#[cfg(feature = "gpu")]
fn tst_050_q2136_a_first_session_played_start_keeps_the_warning_box_which_takes_the_press() {
    let (events, notes) = played_entry("first_session = true\n");
    assert!(
        notes.contains(
            &"closed a quest pop-up the release opened on the new character's entry at 0.0 s (Q-1005, Q-2136)"
                .to_owned()
        ),
        "{notes:#?}"
    );
    assert!(
        !notes
            .iter()
            .any(|note| note.starts_with("closed the status warning box")),
        "{notes:#?}"
    );
    assert!(
        notes.contains(&format!(
            "step 0 (t = 0.000 s, key \"1\"): hotkey:1: taken by an open message box: iwn.status.warnings.0 \
             {ENTRY_TEXT:?}"
        )),
        "{notes:#?}"
    );
    assert!(
        !events.iter().any(|event| event.kind == "skill_used"),
        "{events:?}"
    );
}

/// Q-2645: the recorded id and walk of the walking placement the tests below place beside the character at [5, 5]: a
/// stop until 1.5 s, a leg of 5 m to [9, 9] arriving at 3.5 s, a stop until 4.5 s and a leg of 1 m to [10, 9] arriving
/// at 5 s.
const WALKER: &str = "id = '902d'\nkind = 'monster'\ntemplate = 2\nground = [6, 5]\n\
                      walk = [[1.5, 6, 5], [3.5, 9, 9], [4.5, 9, 9], [5.0, 10, 9]]\n";

/// Q-2645: the start of a setup that places `placement` (its keys) and the placement itself.
fn walker_start(placement: &str) -> (String, Placement) {
    (
        placement_start(&format!("[[session.start.placements]]\n{placement}"), ""),
        toml::from_str(placement).unwrap(),
    )
}

/// Q-2645: each `EntityMove` of the entity `id` among `seen`.
fn moves_of(seen: Vec<ServerMessage>, id: EntityId) -> Vec<cs_proto::EntityMove> {
    seen.into_iter()
        .filter_map(|message| match message {
            ServerMessage::EntityMove(movement) if movement.id == id => Some(movement),
            _ => None,
        })
        .collect()
}

/// Q-2645: sends `steps` of the placed walker `placed` at their times, starting at the present virtual time as the
/// capture's t = 0, and returns whether each was sent (false once the NPC is dead) with the walker's moves that the
/// character's client got, up to `tail` after the last.
fn walk_steps(
    local: &Embedded,
    own: &mut Own,
    placed: &mut Placed,
    steps: &[WalkStep],
    tail: Duration,
) -> (Vec<bool>, Vec<cs_proto::EntityMove>) {
    let id = placed.id;
    let (mut now, mut sent, mut moves) = (0.0, Vec::new(), Vec::new());
    for step in steps {
        moves.extend(moves_of(
            own.during(local, Duration::from_secs_f64(step.t - now)),
            id,
        ));
        now = step.t;
        sent.push(local.walk_step(placed, step).unwrap());
    }
    moves.extend(moves_of(own.during(local, tail), id));
    (sent, moves)
}

/// Q-2645 (REF-020A): a placement with a `walk` and the recorded id `"902d"` goes straight from point to point at the
/// even speed that arrives at each `t`: the character's client gets its moves as an NPC's own steps, one each
/// `npc.step_time` of a moving leg, each at the leg's speed and facing the leg, walking below the run threshold and
/// stopping at each leg's end; a stop sends nothing, and drawn at their speeds the moves reach [9, 9] at 3.5 s and
/// [10, 9] at 5 s. Nothing else moves it: no move follows the last step.
#[test]
fn ref_020a_q2645_a_walking_placement_reaches_its_points_at_their_times() {
    let temp = tempfile::tempdir().unwrap();
    let (start, placement) = walker_start(WALKER);
    let local = hook_replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    let origin = [5.0, 0.0, 5.0];
    let mut placed = local.spawn(&placement, origin, 0.0).unwrap();
    let id = placed.id;
    let steps = local.walk(&placement, origin, &placed).unwrap();
    let step_time = local.content().profile.float("npc.step_time").unwrap();
    let run_threshold =
        cs_profile::engine::entities::EntitySettings::from_profile(&local.content().profile).run_threshold;
    assert!(2.5 < run_threshold, "{run_threshold}");
    // The first leg is a stop: the first step leaves at 1.5 s.
    assert_eq!(steps.first().map(|step| step.t), Some(1.5));
    own.during(&local, Duration::from_millis(300));
    let (sent, moves) = walk_steps(&local, &mut own, &mut placed, &steps, Duration::from_secs(3));
    assert!(sent.iter().all(|&sent| sent));
    assert_eq!(moves.len(), steps.len(), "{moves:?}");
    let leg = |[x, z]: [f32; 2]| x.atan2(z);
    let mut from = [6.0_f32, 5.0];
    let mut arrivals = Vec::new();
    for (movement, step) in moves.iter().zip(&steps) {
        let [x, _, z] = movement.position;
        assert_eq!(movement.position, step.to);
        assert_eq!(movement.speed, Some(step.speed));
        let (speed, heading) = if step.t >= 4.5 {
            (2.0, leg([1.0, 0.0]))
        } else {
            (2.5, leg([3.0, 4.0]))
        };
        assert!((step.speed - speed).abs() < 1e-5, "{step:?}");
        assert!((movement.heading - heading).abs() < 1e-5, "{movement:?}");
        // Below the run threshold it walks; the step that ends each leg stops.
        let stops = [x, z] == [9.0, 9.0] || [x, z] == [10.0, 9.0];
        let mode = if stops {
            cs_proto::MoveMode::Stop
        } else {
            cs_proto::MoveMode::Walk
        };
        assert_eq!(movement.mode, mode, "{movement:?}");
        // Drawn at its speed from where the last move ended, the move ends here at this time.
        let distance = (x - from[0]).hypot(z - from[1]);
        arrivals.push(([x, z], step.t + f64::from(distance / step.speed)));
        from = [x, z];
    }
    for (point, t) in [([9.0, 9.0], 3.5), ([10.0, 9.0], 5.0)] {
        let (_, arrival) = arrivals.iter().find(|(at, _)| *at == point).unwrap();
        assert!((arrival - t).abs() < 1e-4, "{point:?}: {arrival} s, not {t} s");
    }
    // The leg to [9, 9] takes ceil(2 s / step time) steps, each sent one step time after the last.
    let leg_steps: Vec<_> = steps.iter().filter(|step| step.t < 3.5).collect();
    assert_eq!(leg_steps.len(), (2.0 / step_time - 1e-9).ceil() as usize);
    for (index, step) in leg_steps.iter().enumerate() {
        assert!(
            (step.t - (1.5 + index as f64 * step_time)).abs() < 1e-9,
            "{step:?}"
        );
    }
    assert_eq!((placed.id, placed.position), (id, steps.last().unwrap().to));
    local.shutdown().unwrap();
}

/// Q-2645 (REF-020A): a walking placement is an ordinary NPC to the character: its client is shown it as a monster,
/// the character's strike hits it, and it dies as any other (`die`). Death ends its walk: the later steps send
/// nothing and its client gets no move after the death.
#[test]
fn ref_020a_q2645_a_walking_placement_can_be_struck_and_dies_which_ends_its_walk() {
    let temp = tempfile::tempdir().unwrap();
    let (start, placement) = walker_start(&WALKER.replace("ground = [6, 5]", "ground = [5.5, 5]"));
    let local = hook_replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    let character = own.entity;
    let origin = [5.0, 0.0, 5.0];
    let mut placed = local.spawn(&placement, origin, 0.0).unwrap();
    let id = placed.id;
    let kind = own.receives(&local, "the walker's spawn", |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => Some(spawn.kind),
        _ => None,
    });
    assert_eq!(kind, cs_proto::EntityKind::Monster);
    own.send(cs_proto::ClientMessage::AttackStart(cs_proto::AttackStart {
        target: id,
    }));
    own.receives(&local, "the character's strike at the walker", |message| {
        matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == character && hit.target == id)
            .then_some(())
    });
    own.send(cs_proto::ClientMessage::AttackStop(cs_proto::AttackStop {}));
    let steps = local.walk(&placement, origin, &placed).unwrap();
    let (first, later) = steps.split_at(2);
    let (sent, moves) = walk_steps(&local, &mut own, &mut placed, first, Duration::from_millis(200));
    assert_eq!((sent, moves.len()), (vec![true, true], 2));
    let mut npcs = BTreeMap::from([("902d".to_owned(), placed)]);
    own.fire_with(
        &local,
        &mut npcs,
        Event::Die {
            killer: None,
            entity: Some("902d".into()),
            hp: None,
        },
    )
    .unwrap();
    own.death(&local, id);
    let mut placed = npcs.remove("902d").unwrap();
    let later: Vec<_> = later
        .iter()
        .map(|step| WalkStep {
            t: step.t - first[1].t,
            ..*step
        })
        .collect();
    let (sent, moves) = walk_steps(&local, &mut own, &mut placed, &later, Duration::from_secs(1));
    assert!(sent.iter().all(|&sent| !sent), "{sent:?}");
    assert!(moves.is_empty(), "{moves:?}");
    local.shutdown().unwrap();
}

/// Q-2681: the recorded id and `moves` of a placement beside the character at [5, 5]: a stop where it stands at 0 s,
/// a walking message at 0.5 s, a running one at 1.2 s and a stop short of the last point at 1.6 s.
const MOVER: &str = "id = '902d'\nkind = 'monster'\ntemplate = 2\nground = [6, 5]\n\
                     moves = [[0, 6, 5, 0], [0.5, 7, 5, 1.5], [1.2, 9, 5, 7], [1.6, 9.5, 8, 0]]\n";

/// Q-2681 (REF-020A): a placement's `moves` are sent as the recording's own messages: one step per row at its own
/// time, the character's client getting each as a move to the row's point with the row's speed, walking below the run
/// threshold and running from it, a `stop` for speed 0, and facing the way from the row before; no move of ours comes
/// between rows or after the last. Its death ends the moves: a later row sends nothing.
#[test]
fn ref_020a_q2681_moves_are_sent_as_the_recorded_messages_and_end_at_death() {
    let temp = tempfile::tempdir().unwrap();
    let (start, placement) = walker_start(MOVER);
    let local = hook_replay(temp.path(), &start).unwrap();
    let mut own = Own::enter(&local);
    let origin = [5.0, 0.0, 5.0];
    let mut placed = local.spawn(&placement, origin, 0.0).unwrap();
    let id = placed.id;
    let steps = local.walk(&placement, origin, &placed).unwrap();
    let run_threshold =
        cs_profile::engine::entities::EntitySettings::from_profile(&local.content().profile).run_threshold;
    assert!(1.5 < run_threshold && run_threshold <= 7.0, "{run_threshold}");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.t, step.speed, step.stop))
            .collect::<Vec<_>>(),
        [
            (0.0, 0.0, true),
            (0.5, 1.5, false),
            (1.2, 7.0, false),
            (1.6, 0.0, true)
        ]
    );
    own.during(&local, Duration::from_millis(300));
    let (sent, moves) = walk_steps(&local, &mut own, &mut placed, &steps, Duration::from_secs(2));
    assert!(sent.iter().all(|&sent| sent));
    assert_eq!(moves.len(), steps.len(), "{moves:?}");
    let facing = |[x, z]: [f32; 2]| x.atan2(z);
    for (movement, (step, (speed, mode, heading))) in moves.iter().zip(steps.iter().zip([
        (0.0, cs_proto::MoveMode::Stop, None),
        (1.5, cs_proto::MoveMode::Walk, Some(facing([1.0, 0.0]))),
        (7.0, cs_proto::MoveMode::Run, Some(facing([2.0, 0.0]))),
        (0.0, cs_proto::MoveMode::Stop, Some(facing([0.5, 3.0]))),
    ])) {
        assert_eq!(movement.position, step.to, "{movement:?}");
        assert_eq!(movement.speed, Some(speed), "{movement:?}");
        assert_eq!(movement.mode, mode, "{movement:?}");
        if let Some(heading) = heading {
            assert!((movement.heading - heading).abs() < 1e-5, "{movement:?}");
        }
    }
    assert_eq!(
        moves
            .iter()
            .map(|movement| [movement.position[0], movement.position[2]])
            .collect::<Vec<_>>(),
        [[6.0, 5.0], [7.0, 5.0], [9.0, 5.0], [9.5, 8.0]]
    );
    assert_eq!((placed.id, placed.position), (id, steps.last().unwrap().to));
    let mut npcs = BTreeMap::from([("902d".to_owned(), placed)]);
    own.fire_with(
        &local,
        &mut npcs,
        Event::Die {
            killer: None,
            entity: Some("902d".into()),
            hp: None,
        },
    )
    .unwrap();
    own.death(&local, id);
    let mut placed = npcs.remove("902d").unwrap();
    let later = [WalkStep {
        t: 0.1,
        to: steps[1].to,
        speed: 1.5,
        stop: false,
    }];
    let (sent, moves) = walk_steps(&local, &mut own, &mut placed, &later, Duration::from_millis(500));
    assert_eq!(sent, [false]);
    assert!(moves.is_empty(), "{moves:?}");
    local.shutdown().unwrap();
}

/// Q-2645 (REF-020A): a walking placement is passive: an `npc` placement with a walk, of a template that attacks
/// whoever comes near, strikes nothing beside the character (a placed npc without `hold` runs its AI, so only the walk
/// holds it); a walking monster strikes only when a `remote_attack` gives its recorded blow.
#[test]
fn ref_020a_q2645_a_walking_placement_strikes_only_by_remote_attack() {
    let temp = tempfile::tempdir().unwrap();
    let passive = "experience = 20\naggression = 'passive'";
    let files = NPC_HOOKS.map(|(path, text)| {
        let text = if path == "tables/npc_combat.toml" {
            text.replace(
                passive,
                "experience = 20\naggression = 'aggressive'\nsearch_range = 6.0\nattack_interval = 0.4",
            )
        } else {
            text.to_owned()
        };
        (path, text)
    });
    let files = files.each_ref().map(|(path, text)| (*path, text.as_str()));
    let biter = "id = 'biter'\nkind = 'npc'\ntemplate = 2\nground = [6, 5]\nwalk = [[20, 6, 5]]\n";
    let start = placement_start(
        &format!("[[session.start.placements]]\n{WALKER}[[session.start.placements]]\n{biter}"),
        "",
    );
    let local = replay_files(temp.path(), &start, (None, "per_level"), &files).unwrap();
    let mut own = Own::enter(&local);
    let character = own.entity;
    let origin = [5.0, 0.0, 5.0];
    let biter: Placement = toml::from_str(biter).unwrap();
    let biter = local.spawn(&biter, origin, 0.0).unwrap().id;
    let walker: Placement = toml::from_str(&WALKER.replace("ground = [6, 5]", "ground = [5, 6]")).unwrap();
    let walker = local.spawn(&walker, origin, 0.0).unwrap();
    let walker_id = walker.id;
    let strike = |attacker: EntityId| {
        move |message: &ServerMessage| {
            matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == attacker && hit.target == character)
                .then_some(())
        }
    };
    let seen = own.during(&local, Duration::from_millis(2000));
    for attacker in [biter, walker_id] {
        assert!(
            !seen.iter().any(|message| strike(attacker)(message).is_some()),
            "{seen:?}"
        );
    }
    let mut npcs = BTreeMap::from([("902d".to_owned(), walker)]);
    own.fire_with(
        &local,
        &mut npcs,
        Event::RemoteAttack {
            entity: "902d".into(),
            target: "character".into(),
        },
    )
    .unwrap();
    own.receives(&local, "the walker's recorded blow", strike(walker_id));
    local.shutdown().unwrap();
}

/// Q-2645 (REF-020A): `clear_spawns` keeps the zone's own monsters out of its circles: the monster spawn row inside
/// the circle creates nothing the character's client is shown, the monster row outside it and an npc row inside it
/// stay, and a placement inside it is still placed. The report notes the cleared row.
#[test]
fn ref_020a_q2645_clear_spawns_keeps_a_zone_monster_out_of_its_circle() {
    let temp = tempfile::tempdir().unwrap();
    let zone = "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
                [[spawn]]\ntemplate = 2\nposition = [9.0, 0.0, 8.0]\nmove = 'stand'\n\
                [[spawn]]\ntemplate = 2\nposition = [4.0, 0.0, 8.0]\nmove = 'stand'\n\
                [[spawn]]\ntemplate = 1\nposition = [9.5, 0.0, 8.0]\nmove = 'stand'\n";
    let files = NPC_HOOKS.map(|(path, text)| {
        (
            path,
            if path == "zones/synthetic.cszsrv" {
                zone
            } else {
                text
            },
        )
    });
    let start = format!(
        "[session.start]\nclear_spawns = [[9, 8, 2]]\n{CHARACTER}\n[[session.start.placements]]\nid = 'inside'\n\
         kind = 'monster'\ntemplate = 2\nground = [9, 7]\n"
    );
    let local = replay_files(temp.path(), &start, (None, "per_level"), &files).unwrap();
    assert!(
        local.notes.contains(
            &"clear_spawns: zone 1's monster spawn rows 1 create nothing for the capture (Q-2645)".to_owned()
        ),
        "{:#?}",
        local.notes
    );
    let (entry, _) = enter_own(&local);
    let shown: Vec<_> = entry
        .entities
        .iter()
        .filter(|spawn| spawn.kind != cs_proto::EntityKind::Player)
        .map(|spawn| (spawn.kind, [spawn.position[0], spawn.position[2]]))
        .collect();
    assert!(
        shown.contains(&(cs_proto::EntityKind::Monster, [4.0, 8.0])),
        "{shown:?}"
    );
    assert!(
        shown.contains(&(cs_proto::EntityKind::Npc, [9.5, 8.0])),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|&(_, at)| at == [9.0, 8.0]), "{shown:?}");
    let inside: Placement =
        toml::from_str("id = 'inside'\nkind = 'monster'\ntemplate = 2\nground = [9, 7]\n").unwrap();
    local.spawn(&inside, [5.0, 0.0, 5.0], 0.0).unwrap();
    local.shutdown().unwrap();
}
