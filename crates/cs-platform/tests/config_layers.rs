#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use cs_platform::config::{
    ClientConfig, DEFAULT_MAX_FILE_BYTES, Key, Kind, LoadOptions, Player, Profile, Realm, Registry, Source,
    Value,
};

#[allow(dead_code, reason = "the child calls the example's run function directly")]
#[path = "../examples/config_demo.rs"]
mod config_demo;

const TOKEN: &str = "synthetic-fixture-token";

#[test]
#[ignore = "child process entry point for T-ARCH-06"]
fn config_demo_child() {
    let Ok(encoded) = std::env::var("CONFIG_DEMO_TEST_ARGS") else {
        return;
    };
    let args: Vec<OsString> = if encoded.is_empty() {
        Vec::new()
    } else {
        encoded.split('\n').map(Into::into).collect()
    };
    if let Err(error) = config_demo::run(&args, &mut std::io::stdout().lock()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn demo(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "config_demo_child", "--ignored", "--nocapture"])
        .env_clear()
        .env("CONFIG_DEMO_TEST_ARGS", args.join("\n"))
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn output_text(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn t_arch_06_example_shows_the_winning_layer() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(&file, "[server]\nport = 8081\n").unwrap();
    let file_arg = file.to_str().unwrap();
    let token_env = [("CONFIG_DEMO_TOKEN", TOKEN)];
    let with_port = [("CONFIG_DEMO_TOKEN", TOKEN), ("CS_SERVER_PORT", "8082")];

    let default = output_text(demo(&["config", "dump"], &token_env));
    assert!(default.contains("server.port = 8080 [default]"));

    let args = ["--config", file_arg, "config", "dump"];
    let from_file = output_text(demo(&args, &token_env));
    assert!(from_file.contains(&format!("server.port = 8081 [file {file:?}]")));
    let from_env = output_text(demo(&args, &with_port));
    assert!(from_env.contains("server.port = 8082 [environment CS_SERVER_PORT]"));

    let from_flag = output_text(demo(
        &[
            "--config",
            file_arg,
            "config",
            "dump",
            "--set",
            "server.port=8083",
        ],
        &with_port,
    ));
    assert!(from_flag.contains("server.port = 8083 [flag --set]"));
    for dump in [default, from_file, from_env, from_flag] {
        assert!(dump.contains("auth.token = secret environment CONFIG_DEMO_TOKEN [default]"));
        assert!(!dump.contains(TOKEN));
    }
}

#[test]
fn t_arch_06_example_schema_is_available_without_a_secret() {
    let schema = output_text(demo(&["config", "schema"], &[]));
    assert!(
        schema.contains(
            "server.port (integer) default = 8080 | range/allowed = 1..=65535 | Port to listen on."
        )
    );
    assert!(schema.contains("server.enabled (bool) default = true"));
    assert!(schema.contains("auth.token (secret reference) default = secret environment CONFIG_DEMO_TOKEN"));
}

#[test]
fn t_arch_06_example_rejects_unknown_keys_at_startup() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(&file, "[server]\nprto = 8081\n").unwrap();
    let output = demo(
        &["--config", file.to_str().unwrap()],
        &[("CONFIG_DEMO_TOKEN", TOKEN)],
    );
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(&format!("{file:?}")));
    assert!(error.contains("unknown configuration key \"server.prto\""));

    let output = demo(&["config", "dump"], &[("CS_SERVER_PRTO", TOKEN)]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("environment CS_SERVER_PRTO"));
    assert!(!error.contains(TOKEN));

    let dump = output_text(demo(
        &["config", "dump"],
        &[("CONFIG_DEMO_TOKEN", TOKEN), ("CS_OTHER_PROGRAM_KEY", "ignored")],
    ));
    assert!(dump.contains("server.port = 8080"));
}

fn options(file: &Path) -> LoadOptions<'_> {
    LoadOptions {
        file: Some(file),
        ..LoadOptions::default()
    }
}

#[test]
fn t_arch_06_secret_file_and_debug_are_redacted() {
    let temp = tempfile::tempdir().unwrap();
    let config_file = temp.path().join("config.toml");
    let secret_file = temp.path().join("token.txt");
    fs::write(&config_file, "[auth]\ntoken = \"file:token.txt\"\n").unwrap();
    fs::write(&secret_file, TOKEN).unwrap();
    let registry: Registry = Registry::new([Key::new(
        "auth",
        "token",
        Kind::Secret,
        "env:CONFIG_MISSING",
        "Token source.",
    )])
    .unwrap();
    let config = registry
        .load_with_env(options(&config_file), &BTreeMap::new(), &[])
        .unwrap();
    let entry = config.get("auth.token").unwrap();
    let Value::Secret(secret) = entry.value() else {
        panic!("expected a secret")
    };
    assert_eq!(secret.expose_bytes(), TOKEN.as_bytes());
    assert_eq!(format!("{secret:?}"), "<redacted>");
    assert_eq!(secret.to_string(), "<redacted>");
    assert!(!format!("{config:?}").contains(TOKEN));
    let mut dump = Vec::new();
    config.write_dump(&mut dump).unwrap();
    let dump = String::from_utf8(dump).unwrap();
    assert!(dump.contains(&format!(
        "auth.token = secret file {secret_file:?} [file {config_file:?}]"
    )));
    assert!(!dump.contains(TOKEN));
}

#[test]
fn t_arch_06_only_secret_references_are_accepted_and_errors_redact_input() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let registry: Registry = Registry::new([Key::new(
        "auth",
        "token",
        Kind::Secret,
        "env:CS_AUTH_PAYLOAD",
        "Token source.",
    )])
    .unwrap();
    let env = BTreeMap::from([(OsString::from("CS_AUTH_PAYLOAD"), OsString::from(TOKEN))]);
    let config = registry.load_with_env(LoadOptions::default(), &env, &[]).unwrap();
    let Value::Secret(secret) = config.get("auth.token").unwrap().value() else {
        panic!("expected a secret")
    };
    assert_eq!(secret.expose_bytes(), TOKEN.as_bytes());

    for content in [
        format!("[auth]\ntoken = {TOKEN:?}\n"),
        format!("[auth]\ntoken = \"{TOKEN}\n"),
    ] {
        fs::write(&file, content).unwrap();
        let error = registry.load_with_env(options(&file), &env, &[]).unwrap_err();
        assert!(error.to_string().contains("config.toml"));
        assert!(!format!("{error:?} {error}").contains(TOKEN));
    }

    let flag = format!("auth.token={TOKEN}");
    let error = registry
        .load_with_env(LoadOptions::default(), &env, &[OsStr::new(&flag)])
        .unwrap_err();
    assert!(error.to_string().contains("flag --set"));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn t_arch_06_secret_variable_cannot_double_as_a_regular_config_value() {
    let registry: Registry = Registry::new([
        Key::new(
            "auth",
            "token",
            Kind::Secret,
            "env:CS_AUTH_LABEL",
            "Token source.",
        ),
        Key::new("auth", "label", Kind::String, "label", "Visible label."),
    ])
    .unwrap();
    let env = BTreeMap::from([(OsString::from("CS_AUTH_LABEL"), OsString::from(TOKEN))]);
    let error = registry
        .load_with_env(LoadOptions::default(), &env, &[])
        .unwrap_err();
    assert!(error.to_string().contains("also maps to a configuration key"));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn invalid_lower_layers_are_reported_even_with_a_valid_override() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let registry: Registry = Registry::new([Key::new(
        "game",
        "limit",
        Kind::Integer(0..=10),
        "2",
        "Item limit.",
    )])
    .unwrap();
    let flag = [OsStr::new("game.limit=7")];
    let env = BTreeMap::from([(OsString::from("CS_GAME_LIMIT"), OsString::from("11"))]);
    fs::write(&file, "[game]\nlimit = \"3\"\n").unwrap();
    let error = registry
        .load_with_env(options(&file), &env, &flag)
        .unwrap_err()
        .to_string();
    assert!(error.contains(&format!("{file:?}")));
    assert!(error.contains("game.limit"));
    assert!(error.contains("integer"));

    let error = registry
        .load_with_env(LoadOptions::default(), &env, &flag)
        .unwrap_err()
        .to_string();
    assert!(error.contains("environment CS_GAME_LIMIT"));
    assert!(error.contains("0..=10"));

    let error = registry
        .load_with_env(
            LoadOptions::default(),
            &BTreeMap::new(),
            &[OsStr::new("game.limit=-1")],
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("flag --set"));
    assert!(error.contains("game.limit"));
}

#[test]
fn typed_values_use_the_same_constraints_for_defaults_files_and_flags() {
    let registry: Registry = Registry::new([
        Key::new("game", "scale", Kind::Float(0.5..=2.0), "1.0", "Display scale."),
        Key::new("game", "title", Kind::String, "base", "Display title."),
        Key::new("game", "path", Kind::Path, "game.toml", "Game data path."),
        Key::new(
            "game",
            "timeout",
            Kind::Duration(Duration::from_millis(50)..=Duration::from_secs(2)),
            "1s",
            "Timeout.",
        ),
        Key::new("game", "mode", Kind::Enum(&["first", "second"]), "first", "Mode."),
        Key::new(
            "game",
            "labels",
            Kind::Strings,
            r#"["first", "second"]"#,
            "Labels.",
        ),
    ])
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    fs::write(
        &file,
        r#"
[game]
scale = 1.5
title = "from file"
path = "base/game.toml"
timeout = "250ms"
mode = "second"
labels = ["a, b", "c"]
"#,
    )
    .unwrap();
    let env = BTreeMap::new();
    let config = registry
        .load_with_env(options(&file), &env, &[OsStr::new("game.title=a=b")])
        .unwrap();
    let value = |key| config.get(key).unwrap().value();
    assert!(matches!(value("game.scale"), Value::Float(1.5)));
    assert!(matches!(value("game.title"), Value::String(s) if s == "a=b"));
    assert!(matches!(value("game.path"), Value::Path(path) if path == Path::new("base/game.toml")));
    assert!(matches!(value("game.timeout"), Value::Duration(d) if *d == Duration::from_millis(250)));
    assert!(matches!(value("game.mode"), Value::Enum("second")));
    assert!(matches!(value("game.labels"), Value::Strings(items) if items == &["a, b", "c"]));
    for invalid in [
        "game.scale=nan",
        "game.timeout=18446744073709551615h",
        "game.mode=third",
        "game.labels=[true]",
    ] {
        assert!(
            registry
                .load_with_env(options(&file), &env, &[OsStr::new(invalid)])
                .is_err()
        );
    }
}

#[test]
fn arch_064_player_settings_use_a_separate_store() {
    let declaration = Key::new("game", "value", Kind::String, "default", "Test value.");
    let load = LoadOptions::default();
    let environment = BTreeMap::new();
    let client = ClientConfig {
        realm: Registry::<Realm>::new([declaration.clone()])
            .unwrap()
            .load_with_env(load, &environment, &[OsStr::new("game.value=realm")])
            .unwrap(),
        profile: Registry::<Profile>::new([declaration.clone()])
            .unwrap()
            .load_with_env(load, &environment, &[OsStr::new("game.value=profile")])
            .unwrap(),
        player: Registry::<Player>::new([declaration])
            .unwrap()
            .load_with_env(load, &environment, &[OsStr::new("game.value=player")])
            .unwrap(),
    };
    assert!(matches!(client.realm.get("game.value").unwrap().value(), Value::String(s) if s == "realm"));
    assert!(matches!(client.profile.get("game.value").unwrap().value(), Value::String(s) if s == "profile"));
    assert!(matches!(client.player.get("game.value").unwrap().value(), Value::String(s) if s == "player"));
    assert_eq!(client.player.get("game.value").unwrap().source(), &Source::Flag);
}

#[test]
fn config_files_are_bounded_and_must_be_utf8() {
    let registry: Registry = Registry::new([]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("config.toml");
    let env = BTreeMap::new();
    let large = fs::File::create(&file).unwrap();
    large.set_len(DEFAULT_MAX_FILE_BYTES + 1).unwrap();
    drop(large);
    let error = registry.load_with_env(options(&file), &env, &[]).unwrap_err();
    assert!(error.to_string().contains("file exceeds 1048576 bytes"));
    fs::write(&file, b"# at limit").unwrap();
    let limited = LoadOptions {
        max_file_bytes: 10,
        ..options(&file)
    };
    assert!(registry.load_with_env(limited, &env, &[]).is_ok());
    fs::write(&file, b"# over limit").unwrap();
    assert!(
        registry
            .load_with_env(limited, &env, &[])
            .unwrap_err()
            .to_string()
            .contains("file exceeds 10 bytes")
    );
    fs::write(&file, [0xff]).unwrap();
    assert!(
        registry
            .load_with_env(limited, &env, &[])
            .unwrap_err()
            .to_string()
            .contains("UTF-8")
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_environment_and_flags_name_the_source() {
    use std::os::unix::ffi::OsStringExt;

    let registry: Registry =
        Registry::new([Key::new("game", "label", Kind::String, "base", "Game label.")]).unwrap();
    let raw = OsString::from_vec(vec![0xff]);
    let env = BTreeMap::from([(OsString::from("CS_GAME_LABEL"), raw.clone())]);
    let load = LoadOptions::default();
    let error = registry.load_with_env(load, &env, &[]).unwrap_err().to_string();
    assert!(error.contains("environment CS_GAME_LABEL"));
    assert!(error.contains("UTF-8"));
    let error = registry
        .load_with_env(load, &BTreeMap::new(), &[&raw])
        .unwrap_err()
        .to_string();
    assert!(error.contains("flag --set"));
    assert!(error.contains("UTF-8"));

    let registry: Registry = Registry::new([Key::new(
        "auth",
        "token",
        Kind::Secret,
        "env:DEMO_SECRET_PAYLOAD",
        "Token source.",
    )])
    .unwrap();
    let env = BTreeMap::from([(OsString::from("DEMO_SECRET_PAYLOAD"), raw)]);
    let error = registry.load_with_env(load, &env, &[]).unwrap_err().to_string();
    assert!(error.contains("DEMO_SECRET_PAYLOAD must be UTF-8"));
}
