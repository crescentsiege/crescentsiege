#![allow(clippy::unwrap_used)]

// T-SET-03: kill a worker during 1,000 real saves and verify the previous snapshot.
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use cs_client::settings::files::SettingsFile;
use cs_client::settings::store::SettingsStore;
use cs_profile::{Profile, engine};
use toml::Value;

const CHILD_ROOT: &str = "CS_TEST_SETTINGS_CRASH_ROOT";

#[test]
fn crash_save_child() {
    let Some(root) = std::env::var_os(CHILD_ROOT).map(PathBuf::from) else {
        return;
    };
    let base = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let mut store = SettingsStore::open_with_staged_hook(root, &base, false, || {
        let mut output = io::stdout().lock();
        writeln!(output, "save staged").unwrap();
        output.flush().unwrap();
        // Keep the temporary file and the original in place until the parent kills us.
        io::stdin().read_exact(&mut [0]).unwrap();
    })
    .unwrap();
    store.commit("video.vsync", Value::Boolean(false)).unwrap();
    assert!(store.quit_and_wait());
}

#[test]
fn t_set_03_thousand_interrupted_saves_leave_complete_files() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("settings.toml");
    let prior = format!(
        "format = 1\nvideo.vsync = true\nfuture.padding = \"{}\"\n",
        "a".repeat(32 * 1024)
    );
    fs::write(&path, &prior).unwrap();
    let executable = std::env::current_exe().unwrap();
    for trial in 0..1_000 {
        let mut child = Command::new(&executable)
            .args(["--exact", "crash_save_child", "--nocapture"])
            .env(CHILD_ROOT, root.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let sibling = root.path().join(format!(".cs-write-{}-0.tmp", child.id()));
        let output = BufReader::new(child.stdout.take().unwrap());
        let staged = output.lines().any(|line| line.unwrap() == "save staged");
        let killed = child.kill();
        let status = child.wait().unwrap();
        assert!(staged, "child did not stage a save in trial {trial}");
        killed.unwrap();
        assert!(!status.success());

        let staged_file = SettingsFile::parse(&fs::read(&sibling).unwrap()).unwrap();
        assert_eq!(staged_file.get("video.vsync"), Some(&Value::Boolean(false)));
        fs::remove_file(sibling).unwrap();
        let bytes = fs::read(&path).unwrap();
        let snapshot = SettingsFile::parse(&bytes).unwrap();
        assert_eq!(snapshot.get("video.vsync"), Some(&Value::Boolean(true)));
        assert_eq!(bytes, prior.as_bytes());
    }
}
