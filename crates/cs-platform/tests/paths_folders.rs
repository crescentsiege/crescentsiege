#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use cs_platform::paths::{BaseFolders, Paths, Platform, RealmId};

fn injected_base(root: &Path) -> BaseFolders {
    BaseFolders {
        config: root.join("config-root"),
        cache: root.join("cache-root"),
        state: root.join("state-root"),
        pictures: root.join("pictures-root"),
    }
}

#[test]
fn t_plat_04_realm_settings_and_caches_are_independent() {
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("bin").join("client");
    let base = injected_base(root.path());
    let paths = Paths::resolve(&exe, Platform::Linux, || Ok(base.clone())).unwrap();
    let one = paths.for_realm(&RealmId::new("realm-one").unwrap()).unwrap();
    let two = paths.for_realm(&RealmId::new("realm-two").unwrap()).unwrap();

    assert_eq!(
        one.settings(),
        base.config.join("crescentsiege").join("realm-one")
    );
    assert_eq!(
        two.settings(),
        base.config.join("crescentsiege").join("realm-two")
    );
    assert_eq!(one.cache(), base.cache.join("crescentsiege").join("realm-one"));
    assert_eq!(two.cache(), base.cache.join("crescentsiege").join("realm-two"));
}

#[test]
fn t_plat_04_portable_marker_keeps_all_folders_beside_the_executable() {
    let root = tempfile::tempdir().unwrap();
    let install = root.path().join("install");
    fs::create_dir(&install).unwrap();
    fs::write(install.join("portable.toml"), b"").unwrap();
    let exe = install.join("client");

    for platform in [Platform::Windows, Platform::Linux, Platform::MacOs] {
        let paths =
            Paths::resolve(&exe, platform, || Err(std::io::Error::other("base unavailable"))).unwrap();
        assert!(paths.is_portable());
        assert_eq!(paths.settings(), install.join("settings"));
        assert_eq!(paths.cache(), install.join("cache"));
        assert_eq!(paths.logs(), install.join("logs"));
        assert_eq!(paths.screenshots(), install.join("screenshots"));
        let realm = paths.for_realm(&RealmId::new("realm-one").unwrap()).unwrap();
        assert_eq!(realm.settings(), install.join("settings").join("realm-one"));
        assert_eq!(realm.cache(), install.join("cache").join("realm-one"));
        assert!(!paths.settings().exists());
    }
}

#[test]
fn os_specific_folder_layouts() {
    let root = tempfile::tempdir().unwrap();
    let install = root.path().join("install");
    let exe = install.join("client");
    let base = injected_base(root.path());
    for (platform, app, cache_suffix, logs_suffix) in [
        (Platform::Windows, "CrescentSiege", "cache", "logs"),
        (Platform::Linux, "crescentsiege", "", "logs"),
        (Platform::MacOs, "CrescentSiege", "", ""),
    ] {
        let paths = Paths::resolve(&exe, platform, || Ok(base.clone())).unwrap();
        let cache = base.cache.join(app);
        let logs = base.state.join(app);
        assert!(!paths.is_portable());
        assert_eq!(paths.settings(), base.config.join(app));
        assert_eq!(
            paths.cache(),
            if cache_suffix.is_empty() {
                cache
            } else {
                cache.join(cache_suffix)
            }
        );
        assert_eq!(
            paths.logs(),
            if logs_suffix.is_empty() {
                logs
            } else {
                logs.join(logs_suffix)
            }
        );
        assert_eq!(paths.screenshots(), base.pictures.join("Crescent Siege"));
        for path in [paths.settings(), paths.cache(), paths.logs(), paths.screenshots()] {
            assert!(!path.starts_with(&install));
        }
    }
}

#[test]
fn realm_ids_follow_pkg_001() {
    for valid in ["abc", "realm-0", "a01", "---", "con", &"x".repeat(40)] {
        assert_eq!(RealmId::new(valid).unwrap().as_str(), valid);
    }
    for invalid in [
        "",
        "ab",
        &"x".repeat(41),
        "Upper",
        "../outside",
        "a_b",
        "a/b",
        "abé",
        "a b",
    ] {
        assert!(RealmId::new(invalid).is_err(), "accepted {invalid:?}");
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_discovered_paths_are_rejected() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().unwrap();
    let invalid = OsString::from_vec(vec![0xff]);
    let exe = root.path().join(&invalid);
    assert!(Paths::resolve(&exe, Platform::Linux, || Ok(injected_base(root.path()))).is_err());

    let valid_exe = root.path().join("client");
    let mut base = injected_base(root.path());
    base.config.push(&invalid);
    assert!(Paths::resolve(&valid_exe, Platform::Linux, || Ok(base)).is_err());
}

#[cfg(windows)]
#[test]
fn windows_realm_with_a_reserved_dos_name_is_a_real_directory() {
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("client");
    let paths = Paths::resolve(&exe, Platform::Windows, || Ok(injected_base(root.path()))).unwrap();
    let realm = paths.for_realm(&RealmId::new("con").unwrap()).unwrap();
    assert_eq!(realm.settings().file_name().unwrap(), "con");
    fs::create_dir_all(realm.settings()).unwrap();
    let settings = realm.settings().join("settings.toml");
    cs_platform::fs::atomic_write(&settings, b"enabled = true").unwrap();
    assert_eq!(fs::read(settings).unwrap(), b"enabled = true");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "child process entry point for Linux directory discovery"]
fn xdg_child() {
    let Some(pictures) = std::env::var_os("EXPECTED_PICTURES_DIR") else {
        return;
    };
    let paths = Paths::discover().unwrap();
    let config = std::env::var_os("XDG_CONFIG_HOME").unwrap();
    let cache = std::env::var_os("XDG_CACHE_HOME").unwrap();
    let state = std::env::var_os("XDG_STATE_HOME").unwrap();
    assert_eq!(paths.settings(), Path::new(&config).join("crescentsiege"));
    assert_eq!(paths.cache(), Path::new(&cache).join("crescentsiege"));
    assert_eq!(paths.logs(), Path::new(&state).join("crescentsiege/logs"));
    assert_eq!(paths.screenshots(), Path::new(&pictures).join("Crescent Siege"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_discovery_honors_xdg_environment_and_pictures_config() {
    use std::process::Command;

    let root = tempfile::tempdir().unwrap();
    let base = injected_base(root.path());
    fs::create_dir(&base.config).unwrap();
    fs::write(
        base.config.join("user-dirs.dirs"),
        b"XDG_PICTURES_DIR=\"$HOME/My Pictures\"\n",
    )
    .unwrap();
    let exe = std::env::current_exe().unwrap();
    for use_override in [false, true] {
        let mut cmd = Command::new(&exe);
        cmd.args(["--exact", "xdg_child", "--ignored"])
            .env_clear()
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", &base.config)
            .env("XDG_CACHE_HOME", &base.cache)
            .env("XDG_STATE_HOME", &base.state);
        if use_override {
            cmd.env("XDG_PICTURES_DIR", &base.pictures)
                .env("EXPECTED_PICTURES_DIR", &base.pictures);
        } else {
            cmd.env("EXPECTED_PICTURES_DIR", root.path().join("My Pictures"));
        }
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
