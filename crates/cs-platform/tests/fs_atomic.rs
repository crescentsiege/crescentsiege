#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

use cs_platform::fs::{atomic_write, atomic_write_with_staged_hook, validate_file_name};

const CHILD_DESTINATION: &str = "ATOMIC_WRITE_TEST_FILE";

fn settings(version: &str, payload: char) -> String {
    let payload = payload.to_string().repeat(512 * 1024);
    format!("[settings]\nversion = {version:?}\npayload = {payload:?}\n")
}

#[test]
#[ignore = "child process entry point for T-PLAT-04"]
fn settings_writer_child() {
    let Some(path) = std::env::var_os(CHILD_DESTINATION) else {
        return;
    };
    let new = settings("new", 'n');
    atomic_write_with_staged_hook(&path, new.as_bytes(), || {
        let mut output = io::stdout().lock();
        writeln!(output, "save staged").unwrap();
        output.flush().unwrap();
        io::stdin().read_exact(&mut [0]).unwrap();
    })
    .unwrap();
}

#[test]
fn t_plat_04_killing_a_settings_writer_leaves_a_complete_file() {
    let root = tempfile::tempdir().unwrap();
    let old = settings("old", 'o');
    let new = settings("new", 'n');

    for trial in 0..24 {
        let dir = root.path().join(format!("trial-{trial}"));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.toml");
        atomic_write(&file, old.as_bytes()).unwrap();

        let mut writer = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "settings_writer_child", "--ignored", "--nocapture"])
            .env(CHILD_DESTINATION, &file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(writer.stdout.take().unwrap());
        let staged = output.lines().any(|line| line.unwrap() == "save staged");
        let killed = writer.kill();
        let status = writer.wait().unwrap();
        assert!(staged, "child did not stage a save in trial {trial}");
        killed.unwrap();
        assert!(!status.success());

        let sibling = dir.join(format!(".cs-write-{}-0.tmp", writer.id()));
        assert_eq!(fs::read_to_string(sibling).unwrap(), new);
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, old, "torn write in trial {trial}");
        let parsed = text.parse::<toml::Table>().unwrap();
        assert_eq!(
            parsed
                .get("settings")
                .and_then(|s| s.get("version"))
                .and_then(toml::Value::as_str),
            Some("old")
        );
    }
}

#[test]
fn atomic_write_replaces_a_file_and_cleans_up_on_error() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("settings.toml");
    atomic_write(&target, b"old").unwrap();
    atomic_write(&target, b"new").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert!(atomic_write(target.join("."), b"expected a file path").is_err());
    assert_eq!(fs::read(&target).unwrap(), b"new");

    let dir = root.path().join("dir");
    fs::create_dir(&dir).unwrap();
    assert!(atomic_write(&dir, b"cannot replace a directory").is_err());
    assert!(dir.is_dir());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
}

#[test]
fn validates_engine_file_names() {
    for name in ["config.toml", "a-z_0.9", ".temporary", "current"] {
        assert!(validate_file_name(name).is_ok(), "rejected {name:?}");
    }
    for name in [
        "",
        ".",
        "..",
        "a.",
        "a/b",
        "a\\b",
        "a:b",
        "UPPER",
        "abé",
        "has space",
        "a\0b",
        "nul.log",
        "com1",
        "lpt9.txt",
    ] {
        assert!(validate_file_name(name).is_err(), "accepted {name:?}");
    }
}

#[cfg(unix)]
#[test]
fn atomic_write_rejects_a_non_utf8_path() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(OsString::from_vec(vec![0xff]));
    assert!(atomic_write(path, b"data").is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}
