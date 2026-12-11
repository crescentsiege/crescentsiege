//! CLI integration tests for `cs-client` (ARCH-002, ARCH-060, ARCH-061, ARCH-062, ARCH-120,
//! PLAT-030, PLAT-060, PLAT-061, PLAT-062).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const CLIENT_BIN: &str = env!("CARGO_BIN_EXE_cs-client");

struct TestEnv {
    _root: TempDir,
    executable: PathBuf,
    settings_dir: PathBuf,
    logs_dir: PathBuf,
    xdg_config: Option<PathBuf>,
    xdg_cache: Option<PathBuf>,
    xdg_state: Option<PathBuf>,
    xdg_pictures: Option<PathBuf>,
    home: Option<PathBuf>,
}

impl TestEnv {
    fn new() -> io::Result<Self> {
        let root = TempDir::new()?;

        #[cfg(target_os = "linux")]
        {
            let xdg_config = root.path().join("config");
            let xdg_cache = root.path().join("cache");
            let xdg_state = root.path().join("state");
            let xdg_pictures = root.path().join("pictures");
            let home = root.path().join("home");
            let settings_dir = xdg_config.join("crescentsiege");
            let logs_dir = xdg_state.join("crescentsiege").join("logs");
            Ok(Self {
                _root: root,
                executable: PathBuf::from(CLIENT_BIN),
                settings_dir,
                logs_dir,
                xdg_config: Some(xdg_config),
                xdg_cache: Some(xdg_cache),
                xdg_state: Some(xdg_state),
                xdg_pictures: Some(xdg_pictures),
                home: Some(home),
            })
        }

        #[cfg(not(target_os = "linux"))]
        {
            let src = Path::new(CLIENT_BIN);
            let file_name = src.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "client binary path has no file name")
            })?;
            let dst = root.path().join(file_name);
            if fs::hard_link(src, &dst).is_err() {
                fs::copy(src, &dst)?;
            }
            fs::write(root.path().join("portable.toml"), "")?;
            let settings_dir = root.path().join("settings");
            let logs_dir = root.path().join("logs");
            Ok(Self {
                _root: root,
                executable: dst,
                settings_dir,
                logs_dir,
                xdg_config: None,
                xdg_cache: None,
                xdg_state: None,
                xdg_pictures: None,
                home: None,
            })
        }
    }

    fn write_client_toml(&self, contents: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.settings_dir)?;
        let path = self.settings_dir.join("client.toml");
        fs::write(&path, contents)?;
        Ok(path)
    }

    fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        // Strip ambient CS_* config overrides so the test is hermetic.
        for (key, _) in std::env::vars_os() {
            if key
                .to_str()
                .is_some_and(|name| name.starts_with("CS_") || name == "RUST_LOG")
            {
                cmd.env_remove(key);
            }
        }
        if let Some(ref p) = self.xdg_config {
            cmd.env("XDG_CONFIG_HOME", p);
        }
        if let Some(ref p) = self.xdg_cache {
            cmd.env("XDG_CACHE_HOME", p);
        }
        if let Some(ref p) = self.xdg_state {
            cmd.env("XDG_STATE_HOME", p);
        }
        if let Some(ref p) = self.xdg_pictures {
            cmd.env("XDG_PICTURES_DIR", p);
        }
        if let Some(ref p) = self.home {
            cmd.env("HOME", p);
        }
        cmd
    }
}

#[test]
fn t_arch_06_config_schema_exits_zero_and_lists_log_level() {
    let env = TestEnv::new().unwrap();
    let output = env.command().args(["config", "schema"]).output().unwrap();

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("log.level"), "stdout:\n{stdout}");
    assert!(stdout.contains("window.mode"), "stdout:\n{stdout}");
    assert!(stdout.contains("engine.max_step"), "stdout:\n{stdout}");
    assert!(!stdout.contains("max_step_ms"), "stdout:\n{stdout}");
    assert!(
        !env.logs_dir().exists(),
        "config schema must not create the logs directory"
    );
}

#[test]
fn t_arch_06_config_dump_shows_set_flag_winning_over_file() {
    let env = TestEnv::new().unwrap();
    env.write_client_toml("[log]\nlevel = \"warn\"\nmax_files = 3\n")
        .unwrap();

    let output = env
        .command()
        .args(["config", "dump", "--set", "log.level=debug"])
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("log.level = \"debug\" [flag --set]"),
        "expected --set override to win over client.toml:\n{stdout}"
    );
    assert!(
        stdout.contains("log.max_files = 3 [file "),
        "expected file layer value for log.max_files:\n{stdout}"
    );
    assert!(
        !env.logs_dir().exists(),
        "config dump must not create the logs directory"
    );
}

#[test]
fn t_arch_06_unknown_key_in_client_toml_exits_nonzero_naming_key() {
    let env = TestEnv::new().unwrap();
    let _path = env
        .write_client_toml("[log]\nunknown_tuning_knob = 42\n")
        .unwrap();

    let dump_output = env.command().args(["config", "dump"]).output().unwrap();
    assert!(
        !dump_output.status.success(),
        "config dump must fail on unknown key; stdout: {}",
        String::from_utf8_lossy(&dump_output.stdout)
    );
    let dump_stderr = String::from_utf8_lossy(&dump_output.stderr);
    assert!(
        dump_stderr.contains("log.unknown_tuning_knob"),
        "expected stderr to name the unknown key:\n{dump_stderr}"
    );

    let run_output = env.command().arg("--headless").output().unwrap();
    assert!(
        !run_output.status.success(),
        "--headless must fail on unknown key in client.toml"
    );
    let run_stderr = String::from_utf8_lossy(&run_output.stderr);
    assert!(
        run_stderr.contains("log.unknown_tuning_knob"),
        "expected stderr to name the unknown key:\n{run_stderr}"
    );
}

#[test]
fn t_plat_06_diagnostics_exits_zero_and_prints_os_section() {
    let env = TestEnv::new().unwrap();
    let output = env.command().arg("--diagnostics").output().unwrap();

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[OS]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[CPU]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Memory]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[GPU Adapters]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Effective Configuration]"), "stdout:\n{stdout}");
    assert!(stdout.contains("log.level = \"info\""), "stdout:\n{stdout}");
    assert!(
        !env.logs_dir().exists(),
        "--diagnostics must not create the logs directory"
    );
}

/// ARCH-002, PLAT-061: the headless client runs without a window, writes its log and reports a pending crash. With no
/// realm installed the start-up check stops it with its box, so it exits 3 (GST-006, Q-1709).
#[test]
fn t_arch_02_plat_061_gst_006_headless_writes_log_reports_pending_crash_and_exits_3_when_stopped() {
    let env = TestEnv::new().unwrap();
    fs::create_dir_all(env.logs_dir()).unwrap();
    fs::write(
        env.logs_dir().join("crash-2026-01-01t00-00-00.000z.txt"),
        "=== Crescent Siege Crash Report ===\n",
    )
    .unwrap();

    let output = env.command().arg("--headless").output().unwrap();

    assert_eq!(
        output.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("role=startup.use_launcher"));
    let log_file = fs::read_dir(env.logs_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| cs_platform::log::parse_log_file_name("client", name))
                .is_some_and(|(_, part)| part.get() == 1)
        })
        .expect("expected a timestamped client log");
    let log_text = fs::read_to_string(&log_file).unwrap();
    let startup = log_text.lines().next().unwrap();
    for expected in [
        "session started",
        r#"program="cs-client""#,
        "version=",
        "build_id=",
        "target=",
        "developer=false",
        "os=",
        "local_offset=",
        r#"realm="none""#,
    ] {
        assert!(startup.contains(expected), "{startup}");
    }
    assert!(
        log_text.contains("pending crash report"),
        "expected pending crash report notice in log:\n{log_text}"
    );
    assert!(
        log_text.contains(&env.logs_dir().display().to_string()),
        "expected log line to name the logs folder:\n{log_text}"
    );
}
