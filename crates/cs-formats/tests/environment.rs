use cs_formats::environment::{DEFAULT_DAY_LENGTH, ScheduleTime, Target, parse, validate};

const FILE: &str = "zones/test.csenv";
const MINIMAL: &str = include_str!("../fuzz/corpus/environment_parse/minimal.csenv");
const CHANGES: &str = include_str!("../fuzz/corpus/environment_parse/changes.csenv");

#[test]
fn t_env_01_rejects_malformed_environments_with_file_and_key() {
    for (source, key) in [
        (MINIMAL.replace("format = 1", "format = 2"), "format"),
        (
            MINIMAL.replace("format = 1", "format = 1\nunknown = true"),
            "unknown",
        ),
        (
            MINIMAL.replace("[sky]", "[sky]\nstars_max = 4097"),
            "sky.stars_max",
        ),
        (
            MINIMAL.replace("[sky]", "[sky]\nmoon_size = \"small\""),
            "sky.moon_size",
        ),
        (
            MINIMAL.replace("[sky]", "[sky]\nmoon_grid = [0, 4]"),
            "sky.moon_grid",
        ),
        (
            MINIMAL.replace("[weather]", "[initial]\nsky_colour = \"#000000G0\"\n[weather]"),
            "initial.sky_colour",
        ),
        (
            MINIMAL.replace("[weather]", "[initial]\ncloud_textures = [1, 2]\n[weather]"),
            "initial.cloud_textures",
        ),
        (
            MINIMAL.replace(
                "[weather]",
                "[initial]\nlight_camera = { ambient = 5 }\n[weather]",
            ),
            "initial.light_camera.ambient",
        ),
        (
            MINIMAL.replace("[weather]", "[weather]\npetal_drift = { interval = [2, 1] }"),
            "weather.petal_drift.interval",
        ),
        (MINIMAL.replace("id = 1", "id = 0"), "weather.preset[0].id"),
        (
            format!("{MINIMAL}\n[[weather.preset]]\nid=2\nrole='base'"),
            "weather.preset[1].role",
        ),
        (
            format!("{MINIMAL}\n[[weather.preset]]\nid=1\nrole='clear'"),
            "weather.preset[1].id",
        ),
        (CHANGES.replace("size = 0.2", ""), "change[0].size"),
        (
            CHANGES.replace("size = 0.2", "size = 0.2\ncount = 5"),
            "change[0].count",
        ),
        (CHANGES.replace("23:59", "24:00"), "change[0].at"),
        (CHANGES.replace("\"23:59\"", "86400"), "change[0].at"),
        (
            CHANGES.replace("textures = [1, 0]", "textures = [2, 0]"),
            "weather.clouds[0].textures",
        ),
        (
            CHANGES.replace("length = [1, 0]", "length = [1, inf]"),
            "weather.preset[1].rain.length",
        ),
    ] {
        let error = validate(FILE, source.as_bytes(), DEFAULT_DAY_LENGTH).unwrap_err();
        assert_eq!(error.file, FILE);
        assert_eq!(error.key, key, "{error}");
    }
}

#[test]
fn t_env_01_canonical_toml_is_deterministic_and_round_trips_defaults() {
    for source in [MINIMAL, CHANGES] {
        let environment = parse(FILE, source.as_bytes(), DEFAULT_DAY_LENGTH).unwrap();
        let written = environment.to_toml().unwrap();
        assert!(written.contains("moon_grid"));
        assert!(written.contains("petal_gust"));
        let reparsed = parse(FILE, written.as_bytes(), DEFAULT_DAY_LENGTH).unwrap();
        assert_eq!(reparsed, environment);
        assert_eq!(reparsed.to_toml().unwrap(), written);
    }

    let scaled = parse(FILE, CHANGES.as_bytes(), 2400).unwrap();
    assert_eq!(scaled.changes[0].at, ScheduleTime::Clock(86_340));
    assert!((scaled.changes[0].at.game_seconds(2400) - 2398.3333333333335).abs() < 1e-10);
    assert_eq!(scaled.changes[1].target, Target::MoonPhase);
}

// ENV-030: the cloud colour kinds are spelled `cloud_colour_1` and `cloud_colour_2`.
#[test]
fn t_env_01_cloud_colour_kinds_use_the_spec_spelling() {
    let changes = "\n[[change]]\nat = \"06:00\"\nkind = \"cloud_colour_1\"\nduration = 10\ncolour = \"#10203040\"\n\n\
                   [[change]]\nat = \"07:00\"\nkind = \"cloud_colour_2\"\nduration = 0\ncolour = \"#50607080\"\n";
    let source = MINIMAL.replace("\n[weather]", &format!("{changes}\n[weather]"));
    let env = parse(FILE, source.as_bytes(), DEFAULT_DAY_LENGTH).unwrap();
    assert!(matches!(env.changes[0].target, Target::CloudColour1 { .. }));
    assert!(matches!(env.changes[1].target, Target::CloudColour2 { .. }));
    let written = env.to_toml().unwrap();
    assert!(written.contains("kind = \"cloud_colour_1\"") && written.contains("kind = \"cloud_colour_2\""));
    let old = source.replace("cloud_colour_1", "cloud_colour1");
    assert!(validate(FILE, old.as_bytes(), DEFAULT_DAY_LENGTH).is_err());
}
