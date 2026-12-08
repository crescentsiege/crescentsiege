#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use cs_platform::config::{Error, Key, Kind, LoadOptions, Registry, Source, Value};

fn world_registry() -> Registry {
    Registry::with_repeatable_sections(
        [
            Key::new("world", "name", Kind::String, "unnamed", "World name."),
            Key::new(
                "world",
                "capacity",
                Kind::Integer(1..=20),
                "10",
                "World capacity.",
            ),
            Key::new("server", "enabled", Kind::Bool, "true", "Accept connections."),
        ],
        ["world"],
    )
    .unwrap()
}

fn options(file: &Path) -> LoadOptions<'_> {
    LoadOptions {
        file: Some(file),
        ..LoadOptions::default()
    }
}

#[test]
fn t_arch_06_repeatable_entries_keep_order_defaults_and_sources() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(
        &file,
        "[server]\nenabled = false\n[[world]]\nname = 'first'\ncapacity = 7\n[[world]]\nname = 'second'\n",
    )
    .unwrap();
    let registry = world_registry();
    let flag = [OsStr::new("server.enabled=true")];
    let cfg = registry
        .load_with_env(options(&file), &BTreeMap::new(), &flag)
        .unwrap();
    assert_eq!(cfg.repeatable_len("world"), Some(2));
    assert_eq!(cfg.repeatable_len("server"), None);
    assert!(cfg.get_repeatable("world", 2, "capacity").is_none());
    let first = cfg.get_repeatable("world", 0, "capacity").unwrap();
    assert!(matches!(first.value(), Value::Integer(7)));
    assert_eq!(first.source(), &Source::File(file.clone()));
    let second = cfg.get_repeatable("world", 1, "capacity").unwrap();
    assert!(matches!(second.value(), Value::Integer(10)));
    assert_eq!(second.source(), &Source::Default);
    assert_eq!(cfg.get("server.enabled").unwrap().source(), &Source::Flag);

    let mut output = Vec::new();
    cfg.write_dump(&mut output).unwrap();
    let dump = String::from_utf8(output).unwrap();
    assert_eq!(
        dump,
        format!(
            "server.enabled = true [flag --set]\n\
             world[0].capacity = 7 [file {file:?}]\n\
             world[0].name = \"first\" [file {file:?}]\n\
             world[1].capacity = 10 [default]\n\
             world[1].name = \"second\" [file {file:?}]\n"
        )
    );

    let mut output = Vec::new();
    registry
        .handle_command(
            &[
                "config".into(),
                "dump".into(),
                "--set".into(),
                "server.enabled=true".into(),
            ],
            options(&file),
            &mut output,
        )
        .unwrap();
    assert_eq!(output, dump.as_bytes());

    let mut output = Vec::new();
    registry
        .handle_command(&["config".into(), "schema".into()], options(&file), &mut output)
        .unwrap();
    let schema = String::from_utf8(output).unwrap();
    assert!(schema.contains("world[].capacity (integer) default = 10 | range/allowed = 1..=20"));
    assert_eq!(schema.matches("world[].name").count(), 1);
    assert!(schema.contains("server.enabled (bool)"));
}

#[test]
fn t_arch_06_repeatable_entries_can_be_empty() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(&file, "world = []\n").unwrap();
    let registry = world_registry();
    for load in [LoadOptions::default(), options(&file)] {
        let cfg = registry.load_with_env(load, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(cfg.repeatable_len("world"), Some(0));
        let mut output = Vec::new();
        cfg.write_dump(&mut output).unwrap();
        assert!(String::from_utf8(output).unwrap().contains("world = []\n"));
    }
}

#[test]
fn t_arch_06_invalid_repeatable_entries_report_their_index() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let registry = world_registry();
    for (input, key, problem) in [
        (
            "[[world]]\n[[world]]\ncapcity = 9\n",
            "world[1].capcity",
            "unknown",
        ),
        (
            "[[world]]\n[[world]]\ncapacity = 21\n",
            "world[1].capacity",
            "1..=20",
        ),
        (
            "[[world]]\n[[world]]\ncapacity = '7'\n",
            "world[1].capacity",
            "integer",
        ),
        ("world = [{}, 1]\n", "world[1]", "expected a TOML table"),
        (
            "[world]\ncapacity = 10\n",
            "world",
            "expected a TOML array of tables",
        ),
        (
            "[[server]]\nenabled = false\n",
            "server",
            "expected a TOML section table",
        ),
    ] {
        fs::write(&file, input).unwrap();
        let error = registry
            .load_with_env(options(&file), &BTreeMap::new(), &[])
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&format!("{file:?}")), "{message}");
        assert!(message.contains(&format!("{key:?}")), "{message}");
        assert!(message.contains(problem), "{message}");
    }
}

#[test]
fn t_arch_06_repeatable_sections_reject_overrides() {
    let registry = world_registry();
    for flag in ["world.capacity=7", "world[0].capacity=7"] {
        let err = registry
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[OsStr::new(flag)])
            .unwrap_err()
            .to_string();
        assert!(err.contains("repeatable sections do not support --set overrides"));
    }
    let environment = BTreeMap::from([("CS_WORLD_CAPACITY".into(), "7".into())]);
    let error = registry
        .load_with_env(LoadOptions::default(), &environment, &[])
        .unwrap_err();
    assert!(matches!(error, Error::UnknownKey { key, .. } if key == "CS_WORLD_CAPACITY"));
}

#[test]
fn t_arch_06_optional_secret_dump_works_without_its_file() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let secret_file = temp.path().join("test-key.txt");
    let payload = "synthetic-secret-payload";
    let env = BTreeMap::new();
    let registry: Registry =
        Registry::new([Key::new("tls", "key", Kind::OptionalSecret, "", "Key.")]).unwrap();

    let cfg = registry.load_with_env(LoadOptions::default(), &env, &[]).unwrap();
    assert!(matches!(cfg.get("tls.key").unwrap().value(), Value::UnsetSecret));
    let mut schema = Vec::new();
    registry.write_schema(&mut schema).unwrap();
    assert!(
        String::from_utf8(schema)
            .unwrap()
            .contains("tls.key (optional secret reference) default = <unset>")
    );

    fs::write(&file, "[tls]\nkey = 'file:test-key.txt'\n").unwrap();
    let dump = || {
        let mut output = Vec::new();
        registry
            .handle_command(&["config".into(), "dump".into()], options(&file), &mut output)
            .unwrap();
        String::from_utf8(output).unwrap()
    };
    let expected = format!("tls.key = secret file {secret_file:?} [file {file:?}]\n");
    assert_eq!(dump(), expected);
    assert!(
        registry
            .load_with_env(options(&file), &env, &[])
            .unwrap_err()
            .to_string()
            .contains("could not read secret file")
    );

    fs::write(&secret_file, payload).unwrap();
    let cfg = registry.load_with_env(options(&file), &env, &[]).unwrap();
    assert!(
        matches!(cfg.get("tls.key").unwrap().value(), Value::Secret(secret) if secret.expose_bytes() == payload.as_bytes())
    );
    assert_eq!(dump(), expected);
    assert!(!format!("{cfg:?}").contains(payload));

    fs::write(&file, "[tls]\nkey = ''\n").unwrap();
    assert_eq!(dump(), format!("tls.key = <unset> [file {file:?}]\n"));
}

#[test]
fn t_arch_06_repeatable_secret_errors_use_the_entry_index_and_redact() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let payload = "synthetic-secret-payload";
    let registry: Registry = Registry::with_repeatable_sections(
        [
            Key::new("world", "token", Kind::OptionalSecret, "", "World token."),
            Key::new("server", "label", Kind::String, "label", "Server label."),
        ],
        ["world"],
    )
    .unwrap();
    fs::write(&file, "[[world]]\n[[world]]\ntoken = 'env:CS_WORLD_PAYLOAD'\n").unwrap();
    let env = BTreeMap::from([("CS_WORLD_PAYLOAD".into(), payload.into())]);
    let cfg = registry.load_with_env(options(&file), &env, &[]).unwrap();
    assert!(matches!(
        cfg.get_repeatable("world", 0, "token").unwrap().value(),
        Value::UnsetSecret
    ));
    let mut output = Vec::new();
    cfg.write_dump(&mut output).unwrap();
    let dump = String::from_utf8(output).unwrap();
    assert!(dump.contains("world[1].token = secret environment CS_WORLD_PAYLOAD"));
    assert!(!dump.contains(payload));

    fs::write(&file, "[[world]]\n[[world]]\ntoken = 'env:CS_SERVER_LABEL'\n").unwrap();
    let env = BTreeMap::from([("CS_SERVER_LABEL".into(), payload.into())]);
    let error = registry
        .load_with_env(options(&file), &env, &[])
        .unwrap_err()
        .to_string();
    assert!(error.contains("world[1].token"));
    assert!(error.contains("also maps to a configuration key"));
    assert!(!error.contains(payload));

    fs::write(&file, format!("[[world]]\n[[world]]\ntoken = '{payload}'\n")).unwrap();
    let error = registry
        .handle_command(&["config".into(), "dump".into()], options(&file), &mut Vec::new())
        .unwrap_err()
        .to_string();
    assert!(error.contains("world[1].token"));
    assert!(error.contains("expected an empty string or a secret reference"));
    assert!(!error.contains(payload));
}

#[test] // ARCH-060: defaults, then the file, then the environment, then flags; the later layer wins.
fn arch_060_later_layers_win_from_default_to_flag() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(&file, "[server]\nenabled = false\n").unwrap();
    let registry = world_registry();
    let load = |options: LoadOptions<'_>, env: &[(&str, &str)], flags: &[&str]| {
        let env = env
            .iter()
            .map(|&(name, value)| (name.into(), value.into()))
            .collect::<BTreeMap<_, _>>();
        let flags = flags.iter().map(OsStr::new).collect::<Vec<_>>();
        let cfg = registry.load_with_env(options, &env, &flags).unwrap();
        let entry = cfg.get("server.enabled").unwrap();
        let Value::Bool(value) = entry.value() else {
            panic!("expected a bool")
        };
        (*value, entry.source().clone())
    };

    assert_eq!(load(LoadOptions::default(), &[], &[]), (true, Source::Default));
    assert_eq!(
        load(options(&file), &[], &[]),
        (false, Source::File(file.clone()))
    );
    let env = [("CS_SERVER_ENABLED", "true")];
    assert_eq!(
        load(options(&file), &env, &[]),
        (true, Source::Environment("CS_SERVER_ENABLED".into()))
    );
    assert_eq!(
        load(options(&file), &env, &["server.enabled=false"]),
        (false, Source::Flag)
    );
    assert_eq!(
        load(LoadOptions::default(), &[], &["server.enabled=false"]),
        (false, Source::Flag)
    );
}

#[test] // ARCH-062: unknown keys and out-of-range values in any layer fail the load.
fn arch_062_unknown_keys_and_out_of_range_values_fail_the_load() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let registry: Registry = Registry::new([Key::new(
        "game",
        "limit",
        Kind::Integer(1..=20),
        "10",
        "Item limit.",
    )])
    .unwrap();
    let none = BTreeMap::new();

    fs::write(&file, "[game]\nlimt = 3\n").unwrap();
    let error = registry.load_with_env(options(&file), &none, &[]).unwrap_err();
    assert!(
        matches!(&error, Error::UnknownKey { key, .. } if key == "game.limt"),
        "{error}"
    );
    fs::write(&file, "[other]\nlimit = 3\n").unwrap();
    assert!(registry.load_with_env(options(&file), &none, &[]).is_err());
    fs::write(&file, "[game]\nlimit = 21\n").unwrap();
    let error = registry
        .load_with_env(options(&file), &none, &[])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("game.limit") && error.contains("1..=20"),
        "{error}"
    );

    let env = BTreeMap::from([("CS_GAME_LIMT".into(), "3".into())]);
    let error = registry
        .load_with_env(LoadOptions::default(), &env, &[])
        .unwrap_err();
    assert!(
        matches!(&error, Error::UnknownKey { key, .. } if key == "CS_GAME_LIMT"),
        "{error}"
    );
    let env = BTreeMap::from([("CS_GAME_LIMIT".into(), "0".into())]);
    assert!(registry.load_with_env(LoadOptions::default(), &env, &[]).is_err());

    for flag in ["game.limt=3", "game.limit=0", "game.limit=21"] {
        assert!(
            registry
                .load_with_env(LoadOptions::default(), &none, &[OsStr::new(flag)])
                .is_err(),
            "accepted {flag}"
        );
    }
    fs::write(&file, "[game]\nlimit = 20\n").unwrap();
    let cfg = registry.load_with_env(options(&file), &none, &[]).unwrap();
    assert!(matches!(
        cfg.get("game.limit").unwrap().value(),
        Value::Integer(20)
    ));
}
