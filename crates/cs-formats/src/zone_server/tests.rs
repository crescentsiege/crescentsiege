use super::*;

const MINIMAL: &str = "format = 1\nstart = { position = [0, 1, 2], heading = 0 }\n";
const ALL_FIELDS: &str = include_str!("../../fuzz/corpus/zone_server_parse/all-fields.cszsrv");

#[test]
fn t_zon_12_reads_minimal_file_and_defaults() {
    let server = ZoneServer::from_slice(MINIMAL.as_bytes()).unwrap();
    assert_eq!(server.start.position, [0.0, 1.0, 2.0]);
    assert!(server.binds.is_empty());
    assert!(server.warps.is_empty());
    assert!(server.spawns.is_empty());
    assert!(server.switches.is_empty());
    assert!(server.walk_grid.is_none());
    assert!(server.weather.is_none());
}

#[test]
fn t_svd_03_reads_every_spawn_field_and_trigger() {
    let server = ZoneServer::from_slice(ALL_FIELDS.as_bytes()).unwrap();
    assert_eq!(server.walk_grid.as_deref(), Some("zones/sample.cswalk"));
    assert!(matches!(server.warps[0].trigger, Some(WarpTrigger::Rects { .. })));
    assert!(matches!(
        server.warps[1].trigger,
        Some(WarpTrigger::Circle { .. })
    ));
    assert!(matches!(
        server.warps[2].trigger,
        Some(WarpTrigger::Object { object: 7 })
    ));
    assert!(server.warps[3].trigger.is_none());
    assert_eq!(server.warps[1].to_heading, None);
    assert_eq!(server.warps[1].spread, 0.0);
    assert_eq!(server.warps[1].group, 0);
    assert!(server.warps[1].nations.is_empty());
    assert_eq!(server.binds[0].id, 3);
    assert_eq!(server.switches[0].kind, SwitchKind::Lever);
    assert!(server.switches[0].open);
    assert!(!server.switches[1].open);
    let spawn = &server.spawns[0];
    assert_eq!(spawn.heading, SpawnHeading::Radians(-0.25));
    assert_eq!(spawn.movement, SpawnMove::PathOnce);
    assert_eq!(spawn.respawn_mode, RespawnMode::Once);
    assert_eq!(spawn.placement, SpawnPlacement::First);
    assert_eq!(spawn.marks.get("x"), Some(&-3));
    assert_eq!(spawn.objective, Some(9));
    assert_eq!(spawn.war, Some(2));
    assert_eq!(spawn.id_index, Some(152));
    assert_eq!(spawn.talk_arg, Some(30));
    assert_eq!(spawn.surface.as_deref(), Some("bridge"));
    assert_eq!(server.surfaces[0].name, "bridge");
    assert_eq!(
        server.surfaces[0].triangles,
        [[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]]
    );
    assert_eq!(spawn.zone_object, Some(7));
    assert_eq!(
        spawn.area,
        Some(SpawnArea::Rect {
            rect: [8.0, 8.0, 4.0, 4.0]
        })
    );
    assert_eq!(server.spawns[1].heading, SpawnHeading::Random);
    let defaulted = &server.spawns[2];
    assert_eq!(defaulted.heading, SpawnHeading::Random);
    assert_eq!(defaulted.count, 1);
    assert_eq!(defaulted.respawn, 60.0);
    assert_eq!(defaulted.movement, SpawnMove::Stand);
    assert!(defaulted.path.is_empty());
    assert_eq!(defaulted.id_index, None);
    assert_eq!(defaulted.talk_arg, None);
    assert_eq!(defaulted.surface, None);
    validate(ALL_FIELDS.as_bytes()).unwrap();
}

#[test]
fn q2014_spawn_id_index_is_an_optional_u32() {
    let source = format!("{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\nid_index = 4294967295\n");
    let server = ZoneServer::from_slice(source.as_bytes()).unwrap();
    assert_eq!(server.spawns[0].id_index, Some(u32::MAX));
    validate(source.as_bytes()).unwrap();
    for bad in [
        "id_index = -1",
        "id_index = 4294967296",
        "id_index = 1.5",
        "id_index = '7'",
    ] {
        let source = format!("{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\n{bad}\n");
        assert!(
            ZoneServer::from_slice(source.as_bytes()).is_err(),
            "{bad} was accepted"
        );
    }
}

/// SVD-010, ROM-042: a spawn's `room` is 0 by default and at most 250.
#[test]
fn svd_010_rom_042_spawn_room_defaults_to_zero_and_stops_at_250() {
    let spawn = |extra: &str| format!("{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\n{extra}\n");
    let server = ZoneServer::from_slice(spawn("").as_bytes()).unwrap();
    assert_eq!(server.spawns[0].room, 0);
    let server = ZoneServer::from_slice(spawn("room = 250").as_bytes()).unwrap();
    assert_eq!(server.spawns[0].room, MAX_ROOM);
    rejects(&spawn("room = 251"), "spawn[0].room");
    assert!(ZoneServer::from_slice(spawn("room = -1").as_bytes()).is_err());
}

/// ZON-105: `[[surface]]` has a unique name of 1 to 64 bytes and 1 to 4,096 triangles of nine finite numbers, at most
/// 64 of them; a spawn's `surface` names one of them, and an unknown name is refused.
#[test]
fn zon_105_surfaces_are_named_bounded_and_named_by_spawns() {
    let triangle = "[0, 0, 0, 1, 0, 0, 0, 0, 1]";
    let surface =
        |name: &str, triangles: &str| format!("[[surface]]\nname = '{name}'\ntriangles = [{triangles}]\n");
    let spawn = |name: &str| format!("[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\nsurface = '{name}'\n");
    let good = format!("{MINIMAL}{}{}", spawn("deck"), surface("deck", triangle));
    let server = ZoneServer::from_slice(good.as_bytes()).unwrap();
    assert_eq!(server.spawns[0].surface.as_deref(), Some("deck"));
    assert_eq!(server.surfaces.len(), 1);
    assert!(
        ZoneServer::from_slice(MINIMAL.as_bytes())
            .unwrap()
            .surfaces
            .is_empty()
    );

    rejects(&format!("{MINIMAL}{}", spawn("deck")), "spawn[0].surface");
    rejects(
        &format!(
            "{MINIMAL}{}{}",
            surface("deck", triangle),
            surface("deck", triangle)
        ),
        "surface[1].name",
    );
    rejects(&format!("{MINIMAL}{}", surface("", triangle)), "surface[0].name");
    rejects(
        &format!("{MINIMAL}{}", surface(&"n".repeat(65), triangle)),
        "surface[0].name",
    );
    assert!(
        ZoneServer::from_slice(format!("{MINIMAL}{}", surface(&"n".repeat(64), triangle)).as_bytes()).is_ok()
    );
    rejects(
        &format!("{MINIMAL}{}", surface("deck", "")),
        "surface[0].triangles",
    );
    let many = vec![triangle; MAX_SURFACE_TRIANGLES + 1].join(",");
    rejects(
        &format!("{MINIMAL}{}", surface("deck", &many)),
        "surface[0].triangles",
    );
    let most = vec![triangle; MAX_SURFACE_TRIANGLES].join(",");
    assert!(ZoneServer::from_slice(format!("{MINIMAL}{}", surface("deck", &most)).as_bytes()).is_ok());
    rejects(
        &format!("{MINIMAL}{}", surface("deck", "[0, 0, 0, 1, 0, 0, 0, 0, nan]")),
        "surface[0].triangles[0]",
    );
    assert!(
        ZoneServer::from_slice(
            format!("{MINIMAL}{}", surface("deck", "[0, 0, 0, 1, 0, 0, 0, 0]")).as_bytes()
        )
        .is_err(),
        "eight numbers"
    );
    let all: String = (0..=MAX_SURFACES)
        .map(|i| surface(&format!("s{i}"), triangle))
        .collect();
    rejects(&format!("{MINIMAL}{all}"), "surface");
    assert!(
        ZoneServer::from_slice(
            format!("{MINIMAL}[[surface]]\nname = 'a'\ntriangles = [{triangle}]\nlean = 1\n").as_bytes()
        )
        .is_err(),
        "unknown field"
    );
}

/// NQS-002 (Q-2192): a spawn's own `talk_arg` is an optional u32; 0 is a value (its talk runs nothing), absent keeps
/// the template's, and anything that is not a u32 is refused.
#[test]
fn nqs_002_q2192_spawn_talk_arg_is_an_optional_u32() {
    let source = format!(
        "{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\ntalk_arg = 4294967295\n\
         [[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\ntalk_arg = 0\n\
         [[spawn]]\ntemplate = 4\nposition = [2, 0, 2]\n"
    );
    let server = ZoneServer::from_slice(source.as_bytes()).unwrap();
    let args: Vec<_> = server.spawns.iter().map(|spawn| spawn.talk_arg).collect();
    assert_eq!(args, [Some(u32::MAX), Some(0), None]);
    validate(source.as_bytes()).unwrap();
    for bad in [
        "talk_arg = -1",
        "talk_arg = 4294967296",
        "talk_arg = 1.5",
        "talk_arg = '7'",
        "talk_arg = true",
    ] {
        let source = format!("{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\n{bad}\n");
        assert!(
            ZoneServer::from_slice(source.as_bytes()).is_err(),
            "{bad} was accepted"
        );
    }
}

#[test]
fn q1749_spawn_type_overrides_the_template_type_and_defaults_to_none() {
    let source = format!(
        "{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\ntype = 52\n\
         [[spawn]]\ntemplate = 4\nposition = [2, 0, 2]\n"
    );
    let server = ZoneServer::from_slice(source.as_bytes()).unwrap();
    assert_eq!(server.spawns[0].npc_type, Some(52));
    assert_eq!(server.spawns[1].npc_type, None);
    validate(source.as_bytes()).unwrap();
    for bad in ["type = 256", "type = -1", "type = 'merchant'"] {
        let source = format!("{MINIMAL}[[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\n{bad}\n");
        assert!(
            ZoneServer::from_slice(source.as_bytes()).is_err(),
            "{bad} was accepted"
        );
    }
}

#[test]
fn t_zon_12_rejects_syntax_missing_keys_and_wrong_types() {
    assert!(validate(&[0xff]).is_err());
    for (source, expected) in [
        ("format = [", "TOML parse error"),
        ("format = 1", "missing field `start`"),
        (
            "start = { position = [1, 2, 3], heading = 0 }",
            "missing field `format`",
        ),
    ] {
        rejects(source, expected);
    }
    for (from, to, expected) in [
        ("format = 1", "format = 2", "format"),
        ("format = 1", "format = 1\nextra = 0", "unknown field"),
        ("position = [4, 0, 4]", "position = [4, 0]", "position"),
        ("position = [4, 0, 4]", "position = [4, 0, 4, 0]", "position"),
        ("heading = 1.5", "heading = 'north'", "heading"),
        ("heading = 1.5", "heading = 0, extra = 1", "unknown field"),
        ("nation = 1", "nation = 256", "nation"),
        ("to_zone = 65535", "to_zone = 65536", "to_zone"),
        ("id = 3", "id = -1", "id"),
        ("price = 42", "price = 4294967296", "price"),
        ("circle = [6, 7, 1]", "circle = [6, 7, 1], object = 7", "trigger"),
        ("circle = [6, 7, 1]", "triangle = [6, 7, 1]", "trigger"),
        ("circle = [6, 7, 1]", "circle = [6, 7, 1, 2]", "trigger"),
        ("[0, 0, 1, 1]", "[0, 0, 1, 1, 2]", "trigger"),
        ("[7, 8]]", "[7, 8, 9]]", "path"),
        ("kind = \"lever\"", "kind = 'toggle'", "kind"),
        ("kind = \"lever\"", "kind = { lever = [] }", "kind"),
        ("heading = \"random\"", "heading = 'north'", "heading"),
    ] {
        rejects(&ALL_FIELDS.replacen(from, to, 1), expected);
    }
}

#[test]
fn t_zon_12_and_t_svd_03_reject_ranges_and_inconsistent_fields() {
    for (from, to, expected) in [
        ("heading = 1.5", "heading = nan", "start.heading"),
        ("heading = 1.5", "heading = 1e39", "start.heading"),
        ("radius = 2", "radius = -1", "bind[0].radius"),
        ("to_zone = 65535", "to_zone = 0", "warp[0].to_zone"),
        ("to_heading = 2.5", "to_heading = -inf", "warp[0].to_heading"),
        ("spread = 1", "spread = -1", "warp[0].spread"),
        ("name = \"warp.test\"", "name = 'warp..test'", "warp[0].name"),
        ("[[0, 0, 1, 1], [1, 1, 2, 2]]", "[]", "warp[0].trigger.rects"),
        ("[0, 0, 1, 1]", "[1, 0, 0, 1]", "warp[0].trigger.rects[0]"),
        (
            "circle = [6, 7, 1]",
            "circle = [6, 7, -1]",
            "warp[1].trigger.circle",
        ),
        ("id = 4\ntrigger", "id = 3\ntrigger", "warp[1].id"),
        ("block = [3, 4, 3, 6]", "block = [3, 4, 3, 3]", "switch[0].block"),
        ("object = 8", "object = 7", "switch[0].object"),
        ("bind = 3", "bind = 4", "object[0].bind"),
        ("sample.cswalk", "../sample.cswalk", "walk_grid"),
        ("sample.cswalk", "sample.cszone", "walk_grid"),
        ("sample.csevt", "sample.cszone", "events"),
        ("template = 1", "template = 0", "spawn[0].template"),
        ("count = 1000", "count = 1001", "spawn[0].count"),
        ("count = 1000", "count = 0", "spawn[0].count"),
        ("respawn = 86400", "respawn = 86401", "spawn[0].respawn"),
        ("respawn = 86400", "respawn = -1", "spawn[0].respawn"),
        ("path = [[6, 7], [7, 8]]\n", "", "spawn[0].path"),
        ("[7, 8]]", "[nan, 8]]", "spawn[0].path[1]"),
        ("position = [7, 0, 7]", "", "exactly one of position and area"),
        (
            "area = { rect",
            "position = [7, 0, 7]\narea = { rect",
            "exactly one of position and area",
        ),
        (
            "circle = [7, 7, 0]",
            "circle = [7, 7, -1]",
            "spawn[2].area.circle",
        ),
        (
            "confine = [4, 4, 8, 8]",
            "confine = [8, 4, 4, 8]",
            "spawn[0].confine",
        ),
        (
            "confine = [4, 4, 8, 8]",
            "confine = [5, 5, 7, 7]",
            "spawn[0].confine",
        ),
        (
            "intensity = [0, 100]",
            "intensity = [101, 100]",
            "weather.presets[0].intensity",
        ),
        ("interval = [1, 100]", "interval = [2, 1]", "weather.interval"),
        ("weight = 1", "weight = 0", "weather.presets"),
    ] {
        rejects(&ALL_FIELDS.replacen(from, to, 1), expected);
    }
    let bind = "[[bind]]\nid=3\nnation=1\nposition=[0,0,0]\nheading=0\nradius=0\n";
    rejects(&format!("{MINIMAL}{bind}{bind}"), "bind[1].id");
}

#[test]
fn zon_101_bind_id_is_unique_per_nation() {
    let bind =
        |nation: u8| format!("[[bind]]\nid=3\nnation={nation}\nposition=[0,0,0]\nheading=0\nradius=0\n");
    let shared = format!("{MINIMAL}{}{}", bind(1), bind(2));
    let server = ZoneServer::from_slice(shared.as_bytes()).unwrap();
    assert_eq!(
        server.binds.iter().map(|b| (b.id, b.nation)).collect::<Vec<_>>(),
        [(3, 1), (3, 2)]
    );
    rejects(
        &format!("{MINIMAL}{}{}{}", bind(1), bind(2), bind(2)),
        "bind[2].id",
    );
    // An object naming the shared id is accepted (ALL_FIELDS' object names bind 3).
    let second = "[[bind]]\nid = 3\nnation = 2\nposition = [6, 0, 6]\nheading = 0\nradius = 2\n\n";
    let both = ALL_FIELDS.replacen("[[bind]]\n", &format!("{second}[[bind]]\n"), 1);
    let server = ZoneServer::from_slice(both.as_bytes()).unwrap();
    assert_eq!(server.binds.len(), 2);
}

#[test]
fn t_zon_12_and_t_svd_03_check_table_and_list_limits() {
    let server = ZoneServer::from_slice(ALL_FIELDS.as_bytes()).unwrap();
    for (field, invalid) in [
        (
            "bind",
            ZoneServer {
                binds: vec![server.binds[0].clone(); 65],
                ..server.clone()
            },
        ),
        (
            "warp",
            ZoneServer {
                warps: vec![server.warps[0].clone(); 1025],
                ..server.clone()
            },
        ),
        (
            "spawn",
            ZoneServer {
                spawns: vec![server.spawns[1].clone(); 65_537],
                ..server.clone()
            },
        ),
        (
            "object",
            ZoneServer {
                objects: vec![server.objects[0].clone(); 1025],
                ..server.clone()
            },
        ),
        (
            "area_event",
            ZoneServer {
                area_events: vec![server.area_events[0].clone(); 257],
                ..server.clone()
            },
        ),
        (
            "area",
            ZoneServer {
                areas: vec![
                    ServerArea {
                        code: 1,
                        rect: [0.0, 0.0, 1.0, 1.0],
                    };
                    4_097
                ],
                ..server.clone()
            },
        ),
        (
            "area[0].rect",
            ZoneServer {
                areas: vec![ServerArea {
                    code: 1,
                    rect: [2.0, 0.0, 1.0, 1.0],
                }],
                ..server.clone()
            },
        ),
        (
            "switch",
            ZoneServer {
                switches: vec![server.switches[0].clone(); 257],
                ..server.clone()
            },
        ),
    ] {
        assert!(matches!(invalid.check(), Err(Error::Field { field: actual, .. }) if actual == field));
    }
    let rects = format!("[{}]", vec!["[0, 0, 1, 1]"; 257].join(","));
    rejects(
        &ALL_FIELDS.replace("[[0, 0, 1, 1], [1, 1, 2, 2]]", &rects),
        "limit of 256",
    );
    let points = format!("[{}]", vec!["[0, 0]"; 65].join(","));
    rejects(&ALL_FIELDS.replace("[[6, 7], [7, 8]]", &points), "limit of 64");
    rejects(
        &ALL_FIELDS.replace("x = -3", "a=0,b=0,c=0,d=0,e=0,f=0,g=0,h=0,i=0"),
        "limit of 8",
    );
    let preset = "{ id = 1, weight = 1, intensity = [0, 100] }";
    let presets = vec![preset; 33].join(",");
    rejects(&ALL_FIELDS.replace(preset, &presets), "limit of 32");
}

fn rejects(source: &str, expected: &str) {
    let error = validate(source.as_bytes()).expect_err(source).to_string();
    assert!(error.contains(expected), "expected {expected:?} in {error:?}");
}

#[test]
fn t_war_07_switch_open_is_a_bounded_optional_format_one_boolean() {
    let switch = "[[switch]]\nobject = 7\nkind = 'lever'\nnation = 0\n";
    for (field, expected) in [("", false), ("open = false", false), ("open = true", true)] {
        let source = format!("{MINIMAL}{switch}{field}\n");
        let zone = ZoneServer::from_slice(source.as_bytes()).unwrap();
        assert_eq!(zone.format, 1);
        assert_eq!(zone.switches[0].open, expected);
    }
    rejects(&format!("{MINIMAL}{switch}open ="), "TOML parse error");
    rejects(&format!("{MINIMAL}{switch}open = 1"), "boolean");
    rejects(
        &format!("{MINIMAL}{}", switch.repeat(257)),
        "at most 256 switches",
    );
}

#[test]
fn world_weather_parser_rejects_oversized_and_truncated_input() {
    let seed = include_bytes!("../../fuzz/corpus/world_weather_parse/weighted.toml");
    assert_eq!(parse_world_weather(seed).unwrap().presets.len(), 2);
    let prefix = &seed[..seed.len() - 2];
    assert!(matches!(parse_world_weather(prefix), Err(Error::Toml(_))));
    let oversized = vec![b' '; MAX_WORLD_WEATHER_BYTES + 1];
    assert!(matches!(
        parse_world_weather(&oversized),
        Err(Error::Field { .. })
    ));
}

const WORLD_WEATHER_PRESETS: &str = "[weather]\npresets = [{ id = 7, weight = 2, intensity = [10, 25] }]\n";

#[test]
fn nqs_112_world_weather_interval_is_optional_and_checked_when_present() {
    // Q-1530: under `weather.timing = game_hour` the world file may leave `interval` out.
    let without = parse_world_weather(WORLD_WEATHER_PRESETS.as_bytes()).unwrap();
    assert_eq!(without.interval, None);
    assert_eq!(without.presets.len(), 1);
    let with_format = format!("format = 1\n{WORLD_WEATHER_PRESETS}");
    assert_eq!(parse_world_weather(with_format.as_bytes()).unwrap(), without);

    for (interval, expected) in [
        ("[2, 1]", "minimum exceeds maximum"),
        ("[-1, 5]", "weather.interval"),
        ("[0, inf]", "weather.interval"),
        ("[nan, 5]", "weather.interval"),
        ("[1]", "exactly 2 numbers"),
        ("[1, 2, 3]", "exactly 2 numbers"),
        ("'often'", "exactly 2 numbers"),
    ] {
        let source = format!("{WORLD_WEATHER_PRESETS}interval = {interval}\n");
        let error = parse_world_weather(source.as_bytes())
            .expect_err(&source)
            .to_string();
        assert!(error.contains(expected), "expected {expected:?} in {error:?}");
    }
}

#[test]
fn nqs_112_world_weather_interval_round_trips_through_the_parser() {
    // The format has no writer: a present interval reads back as written and an absent one stays absent.
    let seed = include_bytes!("../../fuzz/corpus/world_weather_parse/weighted.toml");
    let with = parse_world_weather(seed).unwrap();
    assert_eq!(with.interval, Some([60.0, 120.0]));
    let source = std::str::from_utf8(seed).unwrap();
    let stripped = source.replace("interval = [60, 120]\n", "");
    assert_ne!(stripped, source);
    let without = parse_world_weather(stripped.as_bytes()).unwrap();
    assert_eq!(without.interval, None);
    assert_eq!(
        Weather {
            interval: Some([60.0, 120.0]),
            ..without
        },
        with
    );
    let game_hour = include_bytes!("../../fuzz/corpus/world_weather_parse/game-hour.toml");
    assert_eq!(parse_world_weather(game_hour).unwrap().interval, None);
}

#[test]
fn zon_101_zone_weather_still_requires_interval() {
    // Q-1530 names only the world file: a zone's own `[weather]` keeps `interval` required.
    rejects(
        &ALL_FIELDS.replacen("interval = [1, 100]\n", "", 1),
        "weather.interval: required in a zone server file",
    );
    let zone = ZoneServer::from_slice(ALL_FIELDS.as_bytes()).unwrap();
    assert_eq!(zone.weather.unwrap().interval, Some([1.0, 100.0]));
}

#[test]
fn t_zon_12_server_areas_read_code_and_rect_and_default_to_none() {
    // ZON-101 `[[area]]` (Q-1604): server-only area codes over rectangles.
    let server = ZoneServer::from_slice(ALL_FIELDS.as_bytes()).unwrap();
    assert!(server.areas.is_empty());
    let source = format!("{ALL_FIELDS}\n[[area]]\ncode = 9\nrect = [1, 2, 3, 4]\n");
    let server = ZoneServer::from_slice(source.as_bytes()).unwrap();
    assert_eq!(
        server.areas,
        [ServerArea {
            code: 9,
            rect: [1.0, 2.0, 3.0, 4.0]
        }]
    );
    let unknown = format!("{ALL_FIELDS}\n[[area]]\ncode = 9\nrect = [1, 2, 3, 4]\nevent = 1\n");
    assert!(ZoneServer::from_slice(unknown.as_bytes()).is_err());
}
