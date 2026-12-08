//! Server acceptance coverage for T-SVD-02 and T-SVD-03.

use cs_formats::table::Value;
use cs_formats::walk::{Flags, WalkGrid};
use cs_formats::zone_server::{RespawnMode, SpawnArea, SpawnHeading, SpawnMove, SpawnPlacement};
use cs_profile::engine::npcs::{LEVELS, NPC_TEMPLATES, RESPAWN_POINTS};
use cs_server::data::{Aggression, AttackStyle, NpcFeature, NpcFlag, NpcKind, NpcTalk};

use super::*;

const FIRST_ZONE: &str = "zones/synthetic.cszsrv";
const SECOND_ZONE: &str = "zones/synthetic-second.cszsrv";
const GRID: &str = "zones/test.cswalk";
const TEMPLATE_SCHEMA: &str = include_str!("npc_templates.schema.toml");
const WAR_PROFILE: &str = "[[war]]\nid = 4\nname = 'war.example'\nzones = [1]\n";
const ZONE_START: &str = "format = 1\nstart = { position = [7, 0, 7], heading = 0 }\n";
const FULL_SPAWN: &str = "
[[warp]]
id = 1
group = 6
to_zone = 2
to_position = [16, 0, 16]

[[spawn]]
template = 7
area = { rect = [9, 9, 6, 6] }
count = 3
heading = 0.25
respawn = 20
move = 'path_loop'
path = [[7, 7], [8, 8]]
respawn_mode = 'once'
placement = 'first'
confine = [6, 6, 10, 10]
zone_object = 8
room = 9
marks = { phase = -1 }
objective = 5
war = 4

[[spawn]]
template = 7
position = [8, 0, 7]

[[spawn]]
template = 7
area = { circle = [8, 4, 2] }
";

fn test_grid() -> Vec<u8> {
    WalkGrid::new(
        [6.0, 6.0],
        1.0,
        2,
        2,
        Flags { z_high_closed: true },
        vec![1, 0, 0, 1],
    )
    .unwrap()
    .to_bytes()
    .unwrap()
}

#[test]
fn t_svd_02_and_03_load_all_fields_in_hosted_release() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", WAR_PROFILE)),
        extra_files: BTreeMap::from([
            ("profile/tables/npc_templates.schema.toml", TEMPLATE_SCHEMA),
            ("tables/npc_templates.toml", include_str!("npc_templates.toml")),
            ("tables/npc_combat.csv", include_str!("npc_combat.csv")),
            (
                "tables/looks.toml",
                "[[row]]\nid = 2\ncharacter = 'characters/hero/hero.cschr'",
            ),
            ("tables/npc_menus.toml", "[[row]]\nid = 1"),
            ("tables/shops.toml", "[[row]]\nid = 2"),
            (
                "tables/item_services.toml",
                "[[row]]\nid = 3\nkey = 'test_service'",
            ),
            ("tables/drop_tables.toml", "[[row]]\nid = 4"),
            (
                "tables/skills.csv",
                "id,name\n19,skill.s19\n20,skill.s20\n21,skill.s21\n",
            ),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,link\n1,4,0,keeper,1,5\n",
            ),
            (
                "tables/respawn_points.toml",
                "[[row]]\nid = 2\nzone = 1\nnation = 2\nto_zone = 2\narea = [6, 6, 9, 9]\nwhole_metres = true\nheading = 0.25\n[[row]]\nid = 3\nzone = 1\nnation = 0\narea = [7, 7, 8, 8]\n",
            ),
            ("tables/levels.csv", "level,experience\n1,50\n2,75\n"),
        ]),
        table_parts: vec![NPC_TEMPLATES],
        asset_roles: BTreeMap::from([
            ("tables/shops.cstbl", Role::Server),
            ("tables/drop_tables.cstbl", Role::Server),
        ]),
        replace_assets: BTreeMap::from([
            (
                FIRST_ZONE,
                format!("{ZONE_START}walk_grid = '{GRID}'\n{FULL_SPAWN}").into_bytes(),
            ),
            // TST-041 (Q-1631): the spawn link 8 and the template link 70 name placed objects.
            (
                super::playability::GEOMETRY,
                super::playability::zone_with_placed_objects(&[8, 70]),
            ),
        ]),
        extra_assets: BTreeMap::from([(GRID, (AssetKind::Zone, Role::Server, test_grid()))]),
        ..Default::default()
    });

    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert!(report.is_ok(), "{:?}", report.problems);
    let bundle = content::load_content(&config.content).unwrap();
    let data = Arc::clone(&bundle.server_data);
    assert_eq!(data.templates().unwrap().len(), 1);
    assert_eq!(data.combat().unwrap().len(), 1);
    assert_eq!(data.respawn_points().unwrap().len(), 2);
    assert_eq!(data.levels().unwrap().len(), 2);
    let npc = data.npc(7).unwrap();
    assert_eq!(npc.column("affinity"), Some(Value::UInt(24)));
    assert_eq!(npc.column("hp_max"), Some(Value::UInt(125)));
    assert_eq!(npc.template.look, Some(2));
    assert_eq!(npc.template.r#type, 2);
    assert_eq!(npc.template.kind, NpcKind::Npc);
    assert_eq!(npc.combat.aggression, Aggression::PassiveFamily);
    assert_eq!(npc.combat.attack_style, AttackStyle::Ranged);
    assert_eq!(npc.combat.feature, Some(NpcFeature::Board));
    assert_eq!(npc.combat.talk, NpcTalk::WarpList);
    assert!(npc.combat.flags.contains(NpcFlag::Healer));
    assert!(!npc.combat.flags.contains(NpcFlag::Object));
    assert_eq!(
        npc.combat.flags.iter().collect::<Vec<_>>(),
        [NpcFlag::Guard, NpcFlag::Healer]
    );
    assert_eq!(npc.combat.cast_skill, Some(19));
    assert_eq!(npc.combat.shop, Some(2));
    // SVD-001 (Q-1561): the profile's `reach_radius`, which players' strikes measure to.
    assert_eq!(
        (
            npc.template.body_radius,
            npc.template.reach_radius,
            npc.template.strike_radius()
        ),
        (0.75, Some(Some(1.25)), 1.25)
    );
    assert_eq!(npc.template.columns().table().schema().columns().len(), 19);
    assert_eq!(npc.combat.columns().table().schema().columns().len(), 36);
    assert_eq!(data.levels().unwrap().get(2).unwrap().experience, 75);
    let respawn = data.respawn_point(1, 2).unwrap();
    assert_eq!(respawn.id, 2);
    assert_eq!(data.respawn_point(1, 3).unwrap().id, 3);
    assert_eq!(data.respawn_point(1, 0).unwrap().id, 3);
    assert!(data.respawn_point(2, 2).is_none());
    assert_eq!((respawn.zone, respawn.nation, respawn.to_zone), (1, 2, Some(2)));
    assert_eq!(respawn.area.iter().collect::<Vec<_>>(), [6.0, 6.0, 9.0, 9.0]);
    assert!(respawn.whole_metres);
    assert_eq!(respawn.heading, Some(0.25));

    let spawns: Vec<_> = data.spawns(1).collect();
    assert_eq!(spawns.iter().map(|spawn| spawn.index).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(data.spawns(2).count(), 0);
    let first = data.spawn(1, 0).unwrap();
    assert_eq!(first.index, 0);
    assert!(data.spawn(1, 3).is_none());
    assert_eq!(data.spawn(1, spawns[0].index).unwrap().index, 1);
    let spawn = first.spawn;
    assert_eq!(first.npc.template.id, 7);
    assert_eq!(first.zone_object(), Some(8));
    assert_eq!(
        spawn.area,
        Some(SpawnArea::Rect {
            rect: [9.0, 9.0, 6.0, 6.0]
        })
    );
    assert_eq!(spawn.count, 3);
    assert_eq!(spawn.heading, SpawnHeading::Radians(0.25));
    assert_eq!(spawn.respawn, 20.0);
    assert_eq!(spawn.movement, SpawnMove::PathLoop);
    assert_eq!(spawn.path, [[7.0, 7.0], [8.0, 8.0]]);
    assert_eq!(spawn.respawn_mode, RespawnMode::Once);
    assert_eq!(spawn.placement, SpawnPlacement::First);
    assert_eq!(spawn.confine, Some([6.0, 6.0, 10.0, 10.0]));
    assert_eq!(spawn.room, 9);
    assert_eq!(spawn.marks.get("phase"), Some(&-1));
    assert_eq!(spawn.objective, Some(5));
    assert_eq!(spawn.war, Some(4));
    assert_eq!(spawns[0].spawn.position, Some([8.0, 0.0, 7.0]));
    assert_eq!(spawns[0].zone_object(), Some(70));
    assert_eq!(
        spawns[1].spawn.area,
        Some(SpawnArea::Circle {
            circle: [8.0, 4.0, 2.0]
        })
    );
    assert_eq!(data.walk_grid(1).unwrap().cells, [1, 0, 0, 1]);
    assert!(data.is_npc_walkable(1, [6.5, 7.0]));
    assert!(!data.is_npc_walkable(1, [7.5, 7.0]));
    assert!(data.is_npc_walkable(2, [50.0, 50.0]));
    assert!(!data.is_npc_walkable(2, [50.0, 0.0]));
}

#[test]
fn t_svd_02_check_content_and_run_report_all_table_errors() {
    // Bypass the source compiler's uniqueness check by changing one compiled nation cell.
    let engine = engine_tables().unwrap();
    let schema = engine.get(RESPAWN_POINTS).unwrap();
    let mut respawns = compile_format(
        schema, "respawn_points.toml",
        b"[[row]]\nid = 1\nzone = 9\nnation = 1\narea = [0,0,1,1]\n[[row]]\nid = 2\nzone = 9\nnation = 2\nto_zone = 10\narea = [0,0,1,1]\n",
        SourceFormat::Toml, &NoResolver, &SourceOptions::default(),
    ).unwrap().bytes;
    let index = u32::from_le_bytes(respawns[64..68].try_into().unwrap()) as usize;
    let column = schema.column_index("nation").unwrap();
    let entry = index + column * 24;
    let offset = u32::from_le_bytes(respawns[entry + 16..entry + 20].try_into().unwrap()) as usize;
    respawns[offset + 1] = 1;

    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 7\nlook = 55\n[[row]]\nid = 9\n",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 7\nflags = ['object', 'healer']\nattack_range = 0\nmoney_min = 10\nshop = 99\ndrop_table = 98\ntalk = 'warp_list'\ntalk_arg = 12\n[[row]]\nid = 8\n",
            ),
            ("tables/shops.csv", "id\n2\n"),
            ("tables/drop_tables.csv", "id\n4\n"),
            (
                "tables/respawn_points.toml",
                "[[row]]\nid = 1\nzone = 1\nnation = 0\narea = [0,0,1,1]",
            ),
            ("tables/levels.csv", "level,experience\n1,1\n3,2\n5,3\n"),
        ]),
        asset_roles: BTreeMap::from([
            ("tables/shops.cstbl", Role::Server),
            ("tables/drop_tables.cstbl", Role::Server),
        ]),
        replace_assets: BTreeMap::from([("tables/respawn_points.cstbl", respawns)]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "tables/npc_templates.cstbl: row key 7, column look",
            "tables/npc_templates.cstbl: row key 9, column id",
            "tables/npc_combat.cstbl: row key 8, column id",
            "tables/npc_combat.cstbl: row key 7, column aggression",
            "tables/npc_combat.cstbl: row key 7, column search_range",
            "tables/npc_combat.cstbl: row key 7, column money_min",
            "tables/npc_combat.cstbl: row key 7, column shop",
            "tables/npc_combat.cstbl: row key 7, column drop_table",
            "tables/npc_combat.cstbl: row key 7, column talk_arg",
            "tables/respawn_points.cstbl: row key 1, column zone",
            "tables/respawn_points.cstbl: row key 2, column to_zone",
            "tables/respawn_points.cstbl: row key 2, column nation, zone",
            "tables/levels.cstbl: row key 3, column level",
            "tables/levels.cstbl: row key 5, column level",
        ],
    );
}

#[test]
fn q1030_check_content_and_run_report_each_silent_feature_without_a_menu() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "tables/npc_templates.csv",
                "id,kind,look\n7,npc,2\n8,npc,2\n9,npc,2\n10,npc,2\n11,npc,2\n",
            ),
            (
                "tables/looks.toml",
                "[[row]]\nid = 2\ncharacter = 'characters/hero/hero.cschr'",
            ),
            (
                "tables/npc_combat.csv",
                "id,feature,menu,talk\n7,board,,none\n8,arenas,,none\n9,board,1,none\n10,,,none\n11,board,,auto\n",
            ),
            ("tables/npc_menus.toml", "[[row]]\nid = 1"),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    let expected = [7, 8].map(|template| {
        content::ContentProblem::asset(
            "tables/npc_combat.cstbl",
            format!("row key {template}, column talk: talk = none prevents the NPC template from opening its feature without a menu (WAR-007/Q-1030)"),
        )
    });
    assert_eq!(report.problems, expected);
    let messages = expected.each_ref().map(ToString::to_string);
    assert_rejected_by_check_and_run(&release, &messages.each_ref().map(String::as_str));
}

#[test]
fn t_svd_03_check_content_and_run_report_all_spawn_errors() {
    let zone = format!(
        "{ZONE_START}
walk_grid = '{GRID}'

[[spawn]]
template = 7
position = [7, 0, 7]
move = 'path_once'

[[spawn]]
template = 7
position = [9, 0, 9]
confine = [5, 5, 6, 6]

[[spawn]]
template = 9
position = [7, 0, -1]
path = [[7, 0]]

[[spawn]]
template = 7
area = {{ circle = [7, 7, -1] }}

[[spawn]]
template = 7
area = {{ rect = [7, -9, 9, -6] }}
objective = 16
"
    );
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", WAR_PROFILE)),
        extra_files: BTreeMap::from([
            ("tables/npc_templates.toml", "[[row]]\nid = 7"),
            ("tables/npc_combat.toml", "[[row]]\nid = 7"),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,link\n1,4,0,flag,1,16\n",
            ),
        ]),
        replace_assets: BTreeMap::from([
            (FIRST_ZONE, zone.into_bytes()),
            (
                SECOND_ZONE,
                format!("{ZONE_START}walk_grid = 'zones/missing.cswalk'").into_bytes(),
            ),
        ]),
        extra_assets: BTreeMap::from([(GRID, (AssetKind::Zone, Role::Client, test_grid()))]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "zones/synthetic.cszsrv: spawn[0].path",
            "zones/synthetic.cszsrv: spawn[1].confine",
            "zones/synthetic.cszsrv: spawn[2].position",
            "zones/synthetic.cszsrv: spawn[2].path[0]",
            "zones/synthetic.cszsrv: spawn[2].template",
            "zones/synthetic.cszsrv: spawn[3].area.circle",
            "zones/synthetic.cszsrv: spawn[4].objective: no keeper or monument links to 16",
            "zones/synthetic.cszsrv: walk_grid: zones/test.cswalk must have kind zone and role server",
            "zones/synthetic-second.cszsrv: walk_grid: asset zones/missing.cswalk is missing",
            "zones/test.cswalk: requires role server",
        ],
    );
}

#[test]
fn t_svd_02_rejects_npc_combat_with_wrong_role_or_no_counterpart_table() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("tables/npc_combat.toml", "[[row]]\nid = 1")]),
        asset_roles: BTreeMap::from([("tables/npc_combat.cstbl", Role::Both)]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "tables/npc_combat.cstbl: requires role server",
            "tables/npc_combat.cstbl: row key 1, column id: missing key 1 in tables/npc_templates.cstbl",
        ],
    );
}

#[test]
fn t_svd_02_rejects_levels_outside_the_narrow_key_range() {
    let engine = engine_tables().unwrap();
    let schema = engine.get(LEVELS).unwrap();
    let mut wide = compile_format(
        schema,
        "levels.csv",
        b"level,experience\n1,100\n",
        SourceFormat::Csv,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes;
    let index = u32::from_le_bytes(wide[64..68].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(wide[index + 16..index + 20].try_into().unwrap()) as usize;
    wide[offset..offset + 4].copy_from_slice(&1001u32.to_le_bytes());
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("tables/levels.csv", "level,experience\n1,100\n")]),
        replace_assets: BTreeMap::from([("tables/levels.cstbl", wide)]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &["tables/levels.cstbl", "column `level`, row 0", "1001"],
    );
}

#[test]
fn t_svd_01_rejects_truncated_walk_grid_and_names_the_reference() {
    let mut grid = test_grid();
    grid.truncate(20);
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([(
            FIRST_ZONE,
            format!("{ZONE_START}walk_grid = '{GRID}'").into_bytes(),
        )]),
        extra_assets: BTreeMap::from([(GRID, (AssetKind::Zone, Role::Server, grid))]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "zones/test.cswalk:",
            "zones/synthetic.cszsrv: walk_grid: zones/test.cswalk is not a valid walk grid",
        ],
    );
}

#[test]
fn t_svd_02_rejects_unreachable_warp_group_even_without_any_warps() {
    let first = format!("{ZONE_START}\n[[spawn]]\ntemplate = 7\nposition = [7, 0, 7]\n");
    let unreachable = "\n[[warp]]\nid = 1\ngroup = 6\nto_zone = 1\nto_position = [7, 0, 7]\n";
    for second_warps in ["", unreachable] {
        let release = build_synthetic_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                ("tables/npc_templates.toml", "[[row]]\nid = 7\n"),
                (
                    "tables/npc_combat.toml",
                    "[[row]]\nid = 7\ntalk = 'warp_list'\ntalk_arg = 6\n",
                ),
            ]),
            replace_assets: BTreeMap::from([
                (FIRST_ZONE, first.as_bytes().to_vec()),
                (SECOND_ZONE, format!("{ZONE_START}{second_warps}").into_bytes()),
            ]),
            ..Default::default()
        });
        assert_rejected_by_check_and_run(
            &release,
            &[
                "tables/npc_combat.cstbl: row key 7, column talk_arg: no warp group 6 in a zone where the template spawns",
            ],
        );
    }
}

#[test]
fn t_svd_02_rejects_ambiguous_profile_columns_for_wld_110() {
    let schema_file = "profile/tables/npc_templates.schema.toml";
    let schema = TEMPLATE_SCHEMA.replace("affinity", "hp_max");
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([(schema_file, TEMPLATE_SCHEMA)]),
        replace_assets: BTreeMap::from([(schema_file, schema.into_bytes())]),
        table_parts: vec![NPC_TEMPLATES],
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &["column hp_max appears in both npc_templates and npc_combat (WLD-110)"],
    );
}

#[test]
fn t_svd_02_and_03_print_deferred_reference_and_spawn_area_warnings() {
    let zone = format!(
        "{ZONE_START}
[[spawn]]
template = 7
area = {{ rect = [6, 8, 9, 2] }}

[[spawn]]
template = 7
area = {{ rect = [9, 2, 6, 8] }}

[[spawn]]
template = 8
area = {{ circle = [8, -4, 2] }}
objective = 5
war = 4
"
    );
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "tables/looks.toml",
                "[[row]]\nid = 2\ncharacter = 'characters/hero/hero.cschr'",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 7\nlook = 2\n[[row]]\nid = 8\nlook = 2\n",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 7\nmenu = 1\nshop = 2\nservice = 3\ndrop_table = 4\ntalk = 'event'\ntalk_arg = 9\n[[row]]\nid = 8\nshop = 2\ntalk = 'quests'\ntalk_arg = 9\n",
            ),
        ]),
        extra_assets: BTreeMap::from([(
            "events/global.csevt",
            (
                AssetKind::Events,
                Role::Server,
                b"format=1\n[[event]]\nid=9".to_vec(),
            ),
        )]),
        replace_assets: BTreeMap::from([
            (FIRST_ZONE, zone.into_bytes()),
            (
                super::playability::CLIPS,
                super::playability::clips(&["idle", "walk", "run", "attack", "hit", "die"]),
            ),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let db_path = work.path().join("server.sqlite");
    let (config_path, key_path) = write_server_config(work.path(), &release, &db_path, "");
    let config = ServerConfig::load(Some(&config_path), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert!(report.is_ok(), "{:?}", report.problems);
    let mut expected: Vec<_> = [
        ("menu", "npc_menus"),
        ("shop", "shops"),
        ("service", "item_services"),
        ("drop_table", "drop_tables"),
    ]
    .into_iter()
    .map(|(column, target)| format!(
        "tables/npc_combat.cstbl: column {column}: reference check deferred, {target} unavailable (SVD-004)"
    ))
    .collect();
    expected.extend([
        "zones/synthetic.cszsrv: spawn.objective: WAR-001/WAR-002 data unavailable, reference check deferred",
        "zones/synthetic.cszsrv: spawn.war: WAR-001/WAR-002 data unavailable, reference check deferred",
        "zones/synthetic.cszsrv: spawn[0].area: area extends outside terrain (TER-033)",
        "zones/synthetic.cszsrv: spawn[1].area: area extends outside terrain (TER-033). WLD-092 places new copies at the first corner [9.0, 2.0] if all placement attempts fail",
        "zones/synthetic.cszsrv: spawn[2].area: area is wholly outside terrain (TER-033). WLD-092 places new copies at the circle centre [8.0, -4.0] if all placement attempts fail",
    ].map(str::to_owned));
    assert_eq!(
        report
            .warnings
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        expected
    );

    let checked = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&config_path)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let stdout = String::from_utf8_lossy(&checked.stdout);
    let warnings: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("WARNING: "))
        .collect();
    assert_eq!(warnings, expected);

    // Startup loads content before opening the TLS key. Its absence makes the command
    // exit deterministically after the warnings are logged, without starting listeners.
    fs::remove_file(key_path).unwrap();
    let started = cmd_with_clean_env()
        .args(["run", "--config"])
        .arg(&config_path)
        .output()
        .unwrap();
    assert!(!started.status.success());
    let logs = String::from_utf8_lossy(&started.stderr);
    for warning in expected {
        assert!(
            logs.contains(&warning),
            "missing startup warning {warning:?}: {logs}"
        );
    }
    assert!(!db_path.exists());
}

#[test]
fn t_svd_02_checks_event_set_kind_and_role() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_assets: BTreeMap::from([
            (
                "events/global.csevt",
                (AssetKind::Raw, Role::Server, b"format = 1".to_vec()),
            ),
            (
                "events/other.csevt",
                (AssetKind::Raw, Role::Client, b"format = 1".to_vec()),
            ),
        ]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "events/global.csevt: expected kind events, found raw",
            "events/other.csevt: expected kind events, found raw",
            "events/other.csevt: requires role server (found client)",
        ],
    );
}

#[test]
fn t_zon_12_rejects_a_client_only_hosted_zone_asset() {
    let release = build_synthetic_release(ReleaseOverrides {
        asset_roles: BTreeMap::from([("zones/synthetic.cszone", Role::Client)]),
        ..Default::default()
    });
    assert_rejected_by_check_and_run(
        &release,
        &[
            "tables/zones.cstbl: row 1 column zone: zones/synthetic.cszone must be server-accessible for a hosted zone",
        ],
    );
}

/// ARCH-021 lets a package mark client-only profile parts with role `client`. The
/// server still loads the whole profile, as `cs-pack` validated it, while its own table checks keep the role filter.
#[test]
fn arch_021_client_role_profile_parts_load_on_the_server() {
    let release = build_synthetic_release(ReleaseOverrides {
        asset_roles: BTreeMap::from([("profile/looks.toml", Role::Client)]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let report = content::check_content(&config.content).unwrap();
    assert!(report.is_ok(), "{report:?}");
    content::load_content(&config.content).unwrap();
}

mod skills;
