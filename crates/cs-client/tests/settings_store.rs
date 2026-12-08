#![allow(clippy::unwrap_used)]

use std::fs::{self, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime};

use cs_client::settings::files::SettingsFile;
use cs_client::settings::flags::SettingFlags;
use cs_client::settings::store::{Notice, RuntimeLimits, SettingsStore, Source, choose_language};
use cs_platform::clock::ManualClock;
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::settings_schema::Applies;
use cs_profile::{MANIFEST_ID, MemorySource, Profile};
use tempfile::tempdir;
use toml::Value;

fn defaults() -> Profile {
    Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
}

fn profile(settings: &str, controls: &str, bindings: &str) -> Profile {
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'",
        )
        .with("profile/ui/settings.toml", settings)
        .with("profile/controls/controls.toml", controls)
        .with("profile/controls/bindings.toml", bindings);
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
}

fn load(path: &Path) -> SettingsFile {
    SettingsFile::parse(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn t_set_02_lenient_values_and_unknown_keys() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.toml");
    fs::write(
        &path,
        r#"format = 1
        "future.setting" = "literal key"
        "future\nkey\"" = "escaped key"
        [future]
        setting = 42
        table = { seen = [1, 2, 3], note = "keep me" }
        [video]
        future = true
        vsync = "yes"
        window_mode = "bad-mode"
        resolution = [1, 19000]
        brightness = 1.06
        frame_cap = 900
        "#,
    )
    .unwrap();
    let mut store = SettingsStore::open(root.path(), &defaults(), false).unwrap();
    store.set_flags(&SettingFlags::default()).unwrap();
    assert_eq!(store.effective("video.vsync").unwrap().source, Source::Schema);
    assert_eq!(
        store.effective("video.window_mode").unwrap().value.as_str(),
        Some("windowed")
    );
    assert_eq!(
        store.effective("video.resolution").unwrap().value,
        Value::Array(vec![Value::Integer(640), Value::Integer(16384)])
    );
    assert_eq!(
        store.effective("video.brightness").unwrap().value.as_float(),
        Some(1.05)
    );
    assert_eq!(
        store.effective("video.frame_cap").unwrap().value.as_integer(),
        Some(500)
    );
    assert!(store.take_notices().is_empty());

    store.commit("video.vsync", Value::Boolean(true)).unwrap();
    assert!(store.quit_and_wait());
    let saved = load(&path);
    assert_eq!(saved.get("video.vsync"), Some(&Value::Boolean(true)));
    assert_eq!(saved.get("video.future"), Some(&Value::Boolean(true)));
    assert_eq!(saved.get("future.setting"), Some(&Value::Integer(42)));
    assert_eq!(
        saved.get("future.table.note").and_then(Value::as_str),
        Some("keep me")
    );
    let output = fs::read_to_string(path).unwrap();
    let toml = output.parse::<toml::Table>().unwrap();
    assert_eq!(
        toml.get("future.setting").and_then(Value::as_str),
        Some("literal key")
    );
    assert_eq!(
        toml.get("future\nkey\"").and_then(Value::as_str),
        Some("escaped key")
    );
    assert!(output.find("video.brightness").unwrap() < output.find("video.frame_cap").unwrap());
    assert!(output.find("video.vsync").unwrap() < output.find("video.future").unwrap());
}

#[test]
fn t_set_02_bad_files_replace_quarantine_and_report_once() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.toml");
    let bad_path = path.with_extension("toml.bad");
    for invalid in [
        vec![0xff],
        b"format = 1\n[bad".to_vec(),
        b"format = 2".to_vec(),
        vec![b' '; 300 * 1024],
    ] {
        fs::write(&path, &invalid).unwrap();
        fs::write(&bad_path, "older quarantine").unwrap();
        let mut store = SettingsStore::open(root.path(), &defaults(), false).unwrap();
        assert!(store.effective("video.vsync").unwrap().value.as_bool().unwrap());
        assert_eq!(store.take_notices(), vec![Notice::FileReset(path.clone())]);
        assert!(store.take_notices().is_empty());
        assert_eq!(fs::read(&bad_path).unwrap(), invalid);
        assert!(!path.exists());
    }
}

#[test]
fn t_set_03_debounce_scope_flag_session_reset_and_retry() {
    let root = tempdir().unwrap();
    let base = defaults();
    let profile = profile("session = ['video.shadows']", "", "");
    let path = root.path().join("settings.toml");
    fs::write(&path, "format = 1\nvideo.frame_cap = 60\n").unwrap();
    let clock = ManualClock::new();
    let mut store = SettingsStore::open_with_clock(root.path(), &base, false, clock.clone()).unwrap();
    store.install_profile(&profile);
    store
        .set_flags(&SettingFlags::parse(["video.frame_cap=120"]).unwrap())
        .unwrap();
    assert_eq!(store.effective("video.frame_cap").unwrap().source, Source::Flag);
    assert_eq!(
        store.commit("video.shadows", Value::Boolean(false)),
        Ok(Applies::Frame)
    );
    store.commit("video.vsync", Value::Boolean(false)).unwrap();
    assert_eq!(
        store.effective("video.vsync").unwrap().value.as_bool(),
        Some(false)
    );
    assert_eq!(store.applied("video.vsync").and_then(Value::as_bool), Some(true));
    store.poll();
    assert_eq!(store.applied("video.vsync").and_then(Value::as_bool), Some(false));
    clock.advance(Duration::from_millis(550));
    store.wait_for_worker().unwrap();
    assert!(load(&path).get("video.vsync").is_none());
    store.commit("video.brightness", Value::Float(1.5)).unwrap();
    // The first deadline has passed, but the second edit restarted the debounce.
    clock.advance(Duration::from_millis(999));
    store.wait_for_worker().unwrap();
    assert!(load(&path).get("video.vsync").is_none());
    clock.advance(Duration::from_millis(1));
    store.wait_for_worker().unwrap();
    let saved = load(&path);
    assert_eq!(saved.get("video.vsync"), Some(&Value::Boolean(false)));
    assert_eq!(saved.get("video.brightness"), Some(&Value::Float(1.5)));
    assert_eq!(saved.get("video.shadows"), None);
    assert_eq!(saved.get("video.frame_cap"), Some(&Value::Integer(60)));

    store.commit("video.frame_cap", Value::Integer(100)).unwrap();
    assert_eq!(store.effective("video.frame_cap").unwrap().source, Source::File);
    store.reset("video.vsync").unwrap();
    assert!(store.quit_and_wait());
    let saved = load(&path);
    assert_eq!(saved.get("video.vsync"), None);
    assert_eq!(saved.get("video.frame_cap"), Some(&Value::Integer(100)));

    let blocker = root.path().join("blocked");
    fs::write(&blocker, "file blocking settings directory").unwrap();
    let mut store = SettingsStore::open_with_clock(&blocker, &base, false, clock.clone()).unwrap();
    store.commit("video.vsync", Value::Boolean(false)).unwrap();
    store.flush().unwrap();
    store.wait_for_worker().unwrap();
    assert_eq!(store.take_notices(), vec![Notice::SaveFailed]);
    store.flush().unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.take_notices().is_empty());
    fs::remove_file(&blocker).unwrap();
    clock.advance(Duration::from_secs(1));
    store.wait_for_worker().unwrap();
    assert!(!blocker.exists());
    assert!(store.quit_and_wait());
    assert_eq!(
        load(&blocker.join("settings.toml")).get("video.vsync"),
        Some(&Value::Boolean(false))
    );
    assert!(store.take_notices().is_empty());
}

#[test]
fn t_set_04_accounts_and_characters_isolate_and_flush() {
    let root = tempdir().unwrap();
    let mut store = SettingsStore::open(root.path(), &defaults(), false).unwrap();
    assert!(!store.can_change("social.refuse_trade"));
    assert!(!store.can_change("interface.names"));
    assert_eq!(
        store.effective("interface.names").unwrap().value.as_bool(),
        Some(true)
    );

    store.login_ok(100).unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.account_ready());
    store.commit("social.refuse_trade", Value::Boolean(true)).unwrap();
    for (world, id) in [(5, 50), (5, 51), (6, 52)] {
        store.select_character(world, id).unwrap();
        store.wait_for_worker().unwrap();
        assert!(store.character_ready());
        assert_eq!(
            store.effective("interface.names").unwrap().value.as_bool(),
            Some(true)
        );
        store.commit("interface.names", Value::Boolean(false)).unwrap();
        if id == 50 {
            store.return_to_character_select().unwrap();
        } else {
            store.world_disconnected().unwrap();
        }
        let path = root.path().join(format!("accounts/100/{world}-{id}.toml"));
        store.wait_for_worker().unwrap();
        assert_eq!(load(&path).get("interface.names"), Some(&Value::Boolean(false)));
    }
    store.logout().unwrap();
    assert!(!store.can_change("interface.names"));

    store.login_ok(200).unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.account_ready());
    assert_eq!(
        store.effective("social.refuse_trade").unwrap().value.as_bool(),
        Some(false)
    );
    store
        .commit("social.refuse_trade", Value::Boolean(false))
        .unwrap();
    store.select_character(5, 50).unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.character_ready());
    assert_eq!(
        store.effective("interface.names").unwrap().value.as_bool(),
        Some(true)
    );
    store.commit("interface.names", Value::Boolean(true)).unwrap();

    store.login_ok(100).unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.account_ready());
    assert_eq!(
        store.effective("social.refuse_trade").unwrap().value.as_bool(),
        Some(true)
    );
    let account = root.path().join("accounts/100");
    store.character_list(5, [50]).unwrap();
    store.wait_for_worker().unwrap();
    assert!(!account.join("5-51.toml").exists());
    assert!(account.join("5-50.toml").is_file());
    assert!(account.join("6-52.toml").is_file());
    assert!(root.path().join("accounts/200/5-50.toml").is_file());
    assert!(store.quit_and_wait());
}

#[test]
fn t_set_04_account_cleanup_keeps_the_newest_character_files() {
    let root = tempdir().unwrap();
    let dir = root.path().join("accounts/1");
    fs::create_dir_all(&dir).unwrap();
    for id in 0..1025 {
        let file = fs::File::create(dir.join(format!("1-{id}.toml"))).unwrap();
        file.set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(id)))
            .unwrap();
    }
    fs::write(dir.join("notes.toml"), b"unrelated").unwrap();
    let mut store = SettingsStore::open(root.path(), &defaults(), false).unwrap();
    store.login_ok(1).unwrap();
    store.character_list(1, 0..1025).unwrap();
    assert!(store.quit_and_wait());
    assert!(!dir.join("1-0.toml").exists());
    assert!(dir.join("1-1024.toml").exists());
    assert!(dir.join("notes.toml").exists());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1025);
}

// SET-036: keep removed actions, write only changes, and give a stored chord precedence.
#[test]
fn bindings_are_deltas_over_profile_and_can_be_disabled() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.toml");
    fs::write(
        &path,
        "format = 1\n[input.bindings]\nsit = ['KeyW']\ngone = ['KeyZ']\n",
    )
    .unwrap();
    let bindings =
        "[[bind]]\naction = 'sit'\nkeys = ['KeyT']\n[[bind]]\naction = 'move_forward'\nkeys = ['KeyW']";
    let enabled = profile("", "", bindings);
    let disabled = profile("", "rebinding = false", bindings);
    let mut store = SettingsStore::open(root.path(), &defaults(), false).unwrap();

    store.install_profile(&disabled);
    assert!(!store.can_change("input.bindings"));
    let keys = |store: &SettingsStore| {
        store
            .effective("input.bindings")
            .unwrap()
            .value
            .as_table()
            .unwrap()
            .clone()
    };
    assert_eq!(
        keys(&store).get("sit").unwrap().as_array().unwrap(),
        &[Value::String("KeyT".into())]
    );
    store.install_profile(&enabled);
    let mut current = keys(&store);
    assert!(!current.contains_key("gone"));
    assert!(
        current
            .get("move_forward")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    current.insert("sit".into(), Value::Array(vec![Value::String("KeyB".into())]));
    current.insert(
        "move_forward".into(),
        Value::Array(vec![Value::String("KeyW".into())]),
    );
    store.commit("input.bindings", Value::Table(current)).unwrap();
    store.flush().unwrap();
    store.wait_for_worker().unwrap();
    assert_eq!(
        load(&path)
            .get("input.bindings.sit")
            .and_then(Value::as_array)
            .unwrap()
            .first()
            .and_then(Value::as_str),
        Some("KeyB")
    );
    let saved = load(&path);
    assert!(saved.get("input.bindings.gone").is_some());
    assert!(saved.get("input.bindings.move_forward").is_none());
    store.reset("input.bindings").unwrap();
    assert!(store.quit_and_wait());
    assert!(load(&path).get("input.bindings.sit").is_none());
    assert!(load(&path).get("input.bindings.gone").is_some());
}

#[test]
fn t_set_16_first_display_defaults_and_scope_precedence() {
    let root = tempdir().unwrap();
    let base = defaults();
    let profile = profile(
        "[defaults]\nvideo.resolution = [1600, 900]\nvideo.frame_cap = 90\n[locked]\nvideo.shadows = false",
        "",
        "",
    );
    let mut store = SettingsStore::open(root.path(), &base, false).unwrap();
    assert_eq!(
        store.effective("video.resolution").unwrap().source,
        Source::Schema
    );
    let display = store.install_profile(&profile);
    assert_eq!(
        display.get("video.resolution"),
        Some(&Value::Array(vec![Value::Integer(1600), Value::Integer(900)]))
    );
    assert_eq!(
        store.effective("video.resolution").unwrap().source,
        Source::Profile
    );
    assert!(store.install_profile(&profile).is_empty());
    assert!(!root.path().join("settings.toml").exists());

    store
        .set_flags(&SettingFlags::parse(["video.frame_cap=900", "video.shadows=true"]).unwrap())
        .unwrap();
    assert_eq!(
        store.effective("video.frame_cap").unwrap().value.as_integer(),
        Some(500)
    );
    assert_eq!(store.effective("video.shadows").unwrap().source, Source::Locked);
    assert!(!store.can_change("video.shadows"));
    for flag in [
        "state.last_world_group=2",
        "quests.tracked=[]",
        "video.bogus=1",
        "video.vsync=1",
        "video.vsync=maybe",
    ] {
        assert!(
            SettingFlags::parse([flag])
                .and_then(|flags| store.set_flags(&flags))
                .is_err()
        );
    }
    assert!(SettingFlags::parse(std::iter::repeat_n("video.vsync=true", 65)).is_err());
    assert!(store.quit_and_wait());
    assert!(!root.path().join("settings.toml").exists());
}

#[test]
fn set_027_language_follows_availability_launcher_os_and_restart() {
    let root = tempdir().unwrap();
    fs::write(
        root.path().join("settings.toml"),
        "format = 1\ninterface.language = 'zz'\n",
    )
    .unwrap();
    let base = defaults();
    let mut store = SettingsStore::open(root.path(), &base, false).unwrap();
    let languages = vec!["en".into(), "pt-br".into(), "fr".into()];
    store.set_runtime_limits(RuntimeLimits {
        languages: Some(languages.clone()),
        ..RuntimeLimits::default()
    });
    store.install_profile(&base);
    assert_eq!(
        store.effective("interface.language").unwrap().value.as_str(),
        Some("")
    );
    let os = ["xx".into(), "FR-ca".into(), "pt-BR".into()];
    assert_eq!(store.language(Some("EN"), &os, "en"), "en");
    assert_eq!(store.language(None, &os, "en"), "fr");
    assert_eq!(store.language(None, &["PT-br".into()], "en"), "pt-br");
    assert_eq!(store.language(None, &[], "en"), "en");
    assert_eq!(
        choose_language("PT-br", Some("fr"), &os, &languages, "en"),
        "pt-br"
    );
    assert_eq!(
        store.commit("interface.language", Value::String("pt-BR".into())),
        Ok(Applies::Restart)
    );
    assert_eq!(
        store.effective("interface.language").unwrap().value.as_str(),
        Some("pt-BR")
    );
    assert_eq!(store.language(None, &os, "en"), "fr");
    assert!(store.quit_and_wait());
}

/// SET-070: a stored `full` reads as `basic` outside developer mode, and committing it there stores `basic`.
#[test]
fn set_070_stored_full_reads_as_basic_outside_developer_mode() {
    for (developer, shown) in [(false, "basic"), (true, "full")] {
        let root = tempdir().unwrap();
        fs::write(
            root.path().join("settings.toml"),
            "format = 1\ninterface.stats_overlay = 'full'\n",
        )
        .unwrap();
        let base = defaults();
        let mut store = SettingsStore::open(root.path(), &base, developer).unwrap();
        store.install_profile(&base);
        let value = |store: &SettingsStore| {
            store
                .effective("interface.stats_overlay")
                .and_then(|effective| effective.value.as_str().map(str::to_owned))
        };
        assert_eq!(value(&store).as_deref(), Some(shown), "developer {developer}");
        store
            .commit("interface.stats_overlay", Value::String("fps".into()))
            .unwrap();
        assert_eq!(value(&store).as_deref(), Some("fps"));
        store
            .commit("interface.stats_overlay", Value::String("full".into()))
            .unwrap();
        assert_eq!(value(&store).as_deref(), Some(shown), "developer {developer}");
        assert!(store.quit_and_wait());
    }
}
