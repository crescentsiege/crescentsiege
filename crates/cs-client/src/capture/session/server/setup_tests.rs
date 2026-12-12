use cs_storage::{
    StorageOwner, clans,
    world::{WorldRequest, WorldResponse},
};

use super::{rank_mark_tests::fixture, *};

/// The first-login quest of the synthetic release (`auto_offer = start`).
const INTRO: u32 = 91;

/// A synthetic release with the tables a REF-020A setup's new fields read: levels, clan tiers and cloaks, the
/// inventory areas with storage, and a quest a first login starts; `hud` adds a `profile/hud.toml`, and `mode` is
/// WLD-094's `level.experience_mode`. `extra` adds or replaces files; a `profile/<part>.toml` among them turns on
/// that part, and a `profile/world/<part>.toml` the `<part>_world` part. `assets` adds binary package assets; one under the fixture's zone or terrain ID replaces that asset.
fn release(
    root: &Path,
    hud: Option<&str>,
    mode: &str,
    extra: &[(&str, &str)],
    assets: &[(&str, &[u8])],
) -> std::path::PathBuf {
    fixture::release_with_roles(
        root,
        |files| {
            let mut parts = "\"logout\", \"social\", \"level\"".to_owned();
            for part in hud.map(|_| "hud").into_iter().chain(
                extra
                    .iter()
                    .filter_map(|(path, _)| path.strip_prefix("profile/")?.strip_suffix(".toml")),
            ) {
                // A `profile/world/<part>.toml` is the `<part>_world` part's file.
                let part = part
                    .strip_prefix("world/")
                    .map_or_else(|| part.to_owned(), |part| format!("{part}_world"));
                parts.push_str(&format!(", \"{part}\""));
            }
            let parts = parts.as_str();
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            *manifest = std::str::from_utf8(manifest)
                .unwrap()
                .replace("\"logout\"", parts)
                .into_bytes();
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
                files.insert((*path).into(), text.as_bytes().to_vec());
            }
            for (path, bytes) in assets {
                files.insert((*path).into(), bytes.to_vec());
            }
        },
        &BTreeMap::new(),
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
fn replay_release(root: &Path, start: &str, release: &Path) -> Result<Embedded> {
    let folder = root.join("hud/setup");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("start.toml"), start).unwrap();
    fs::write(
        folder.join("steps.toml"),
        "[[step]]\nt = 0\naction = 'mark'\nname = 'image'\n",
    )
    .unwrap();
    let capture: cs_engine::capture::model::Capture =
        toml::from_str("kind = 'screenshot'\nviewport = { width = 1024, height = 768 }").unwrap();
    let recording =
        Recording::read_sidecars(&folder, capture, "setup".into(), Some("image.png".into()), vec![])?;
    let source = Content::open(release)?;
    Embedded::start(&recording, &source, release)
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
compare = 'ui'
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
    let start = session_start("", "grade = 3\n").replace("compare = 'ui'", "compare = 'ui'\npremium = 5");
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
    format!("[session.start]\ncompare = 'ui'\n{CHARACTER}\n{placements}\n{events}")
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

    // Held: the zone runs no AI for it. Released: its AI acts again on the next ticks.
    let before = last_action(&local, zone, id);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(last_action(&local, zone, id), before);
    local.spawn(&keeper_placement(), [5.0, 0.0, 5.0], 0.0).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while last_action(&local, zone, id) == before {
        assert!(
            std::time::Instant::now() < deadline,
            "the unheld zone spawn stayed held"
        );
        std::thread::sleep(Duration::from_millis(50));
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
        from: Some("character".into()),
    };
    let ServerMessage::Notice(notice) =
        presentation(&event, profile, 1, (Some("Sender".into()), None, None)).unwrap()
    else {
        panic!("not a notice")
    };
    assert_eq!(
        (notice.literal.as_deref(), notice.from.as_deref()),
        (Some("A notice"), Some("Sender"))
    );
    let ServerMessage::Notice(unnamed) = presentation(&event, profile, 1, (None, None, None)).unwrap() else {
        panic!("not a notice")
    };
    assert_eq!(unnamed.kind, notice.kind);
    assert_eq!(unnamed.from, None);
    local.shutdown().unwrap();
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
    Event::WarOpen {
        war,
        zones: None,
        seconds: None,
    }
}

fn zone_change(zone: u16) -> Event {
    Event::ZoneChange {
        zone: Zone::Row(zone),
        position: None,
        heading: None,
    }
}

/// Q-1731: a `war_open` without `war` opens the profile's war holding the next `zone_change` zone, else the profile's
/// only nation war; it opens the war's own zones.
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
    let ServerMessage::WarState(state) =
        presentation(&events[0].event, &content.profile, 1, (None, Some(5), None)).unwrap()
    else {
        panic!("not a war state")
    };
    assert_eq!((state.war, state.zones), (5, vec![2]));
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
    let error = replay_files(
        &temp.path().join("two"),
        &placement_start("", &format!("{events}{zone}")),
        (None, "per_level"),
        &wars,
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "server_events entry 1 at t=0.5: war_open names no war, and the profile has neither a war holding zone 2 \
         (the next zone_change's) nor a single nation war"
    );
}

/// A start in zone 1 with `root` (such as a `war`) at the start's root.
fn war_start(root: &str) -> String {
    format!("[session.start]\ncompare = 'ui'\n{root}{CHARACTER}")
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
            presentation(&flags, profile, zone, (None, None, local.war)).unwrap()
        else {
            panic!("not war objectives")
        };
        assert_eq!(objectives.war, 4, "zone {zone}");
    }
    // Without a start war, the zone's first profile war; a named war is kept.
    let ServerMessage::WarObjectives(objectives) =
        presentation(&flags, profile, 1, (None, None, None)).unwrap()
    else {
        panic!("not war objectives")
    };
    assert_eq!(objectives.war, 3);
    let named = Event::WarmapFlags {
        war: Some(3),
        owners: vec![],
    };
    let ServerMessage::WarObjectives(objectives) =
        presentation(&named, profile, 1, (None, None, local.war)).unwrap()
    else {
        panic!("not war objectives")
    };
    assert_eq!(objectives.war, 3);
    local.shutdown().unwrap();
}

/// Nations 1 and 2 of a synthetic release; their names are in the default language's strings ([`nation_names`]).
const NATIONS: [(&str, &str); 1] = [(
    "tables/nations.toml",
    "[[row]]\nid = 1\nname = 'nation.hill'\nselect_scene = 'profile/level.toml'\n\
     [[row]]\nid = 2\nname = 'nation.sea_harbor'\nselect_scene = 'profile/level.toml'\n",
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
            "[session.start]\ncompare = 'ui'\n{CHARACTER}nation = {own}\n\
             [[session.start.placements]]\nid = 'other'\nkind = 'player'\nname = 'Other'\nnation = {other}\n"
        );
        let local = nation_replay(&temp.path().join(index.to_string()), &start).unwrap();
        assert_eq!(seeded(&local, local.replay.unwrap().0), 2, "{own}");
        assert_eq!(seeded(&local, local.players["other"].character), 1, "{other}");
        local.shutdown().unwrap();
    }
    let unknown = format!("[session.start]\ncompare = 'ui'\n{CHARACTER}nation = 'Sea Harbour'\n");
    let error = nation_replay(&temp.path().join("unknown"), &unknown)
        .err()
        .unwrap();
    assert!(error.is::<PrerequisiteMissing>(), "{error}");
    assert!(
        error.to_string().contains("profile nation \"Sea Harbour\""),
        "{error}"
    );
    let unknown = format!(
        "[session.start]\ncompare = 'ui'\n{CHARACTER}nation = 2\n\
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
    let terrain = local.terrain.as_ref().unwrap();
    assert_eq!(terrain.asset().header.samples_per_side, SIDE);
    assert_eq!(local.ground(6.0, 6.0).unwrap(), [6.0, HEIGHT, 6.0]);
    local.shutdown().unwrap();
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

/// Logs the capture's own character in as the replay client does: the connection, its entry and what it received
/// while entering.
async fn login_own(local: &Embedded) -> (cs_bot::Bot, cs_proto::EnterWorld, cs_bot::ZoneEntry) {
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
    let start = format!(
        "[session.start]\ncompare = 'ui'\n{CHARACTER}equipment = [{{ slot = {slot}, item = {item} }}]\n{familiar}"
    );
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
            pacing.wait();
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
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while trader.trade_phase() != cs_proto::TradePhase::Asked {
        assert!(
            std::time::Instant::now() < deadline,
            "the placed player was not asked"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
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

/// REF-020A: a `dead` placement is a corpse that stays: the replay spawns it held (or binds the zone's own spawn) and
/// kills it with no killer, so the character's client gets its `Death`, and the corpse outlasts the profile's corpse
/// time until it is released.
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
    let corpse = local.spawn(&corpse, [5.0, 0.0, 5.0], 0.0).unwrap().id;
    assert_eq!(own.death(&local, corpse), None);
    let keeper = Placement {
        dead: true,
        ..keeper_placement()
    };
    let keeper = local.spawn(&keeper, [5.0, 0.0, 5.0], 0.0).unwrap().id;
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

/// REF-020A, NQS-005: `quest_menu` sends the character the quest list of its `greeting` template
/// (`quest_menu_for_test`): with `npc` 0 addressed to no NPC, and with an NPC template (Q-1750: engine template ids)
/// at the first live placement of it, else at the zone's own spawn of it, also once that placement died (Q-1749). A
/// template with no live NPC and a greeting with no quest are refused, naming the event.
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
    let menu = |npc: u32| Event::QuestMenu { greeting: 4, npc };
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
        },
    )
    .unwrap();
    own.fire_with(&local, &mut npcs, menu(4)).unwrap();
    assert_eq!(opened(&mut own), (spawned, vec![42]));
    for (event, expected) in [
        (
            menu(3),
            "quest_menu (greeting 4, NPC 3): no live NPC of template 3 is placed or spawned in the character's zone",
        ),
        (
            Event::QuestMenu { greeting: 1, npc: 0 },
            "quest_menu (greeting 1, NPC 0): the server refused it (",
        ),
    ] {
        let error = own.fire_with(&local, &mut npcs, event).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{error}");
    }
    local.shutdown().unwrap();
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
            .fire_with(&local, &mut npcs, Event::QuestMenu { greeting, npc })
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
    }
    local.shutdown().unwrap();
}
