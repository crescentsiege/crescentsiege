//! Real T-UIS-04/PLAT-021 input through winit's XIM backend.

#![cfg(all(target_os = "linux", feature = "dev"))]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::{
    fs, io,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

const TEST: &str = "t_uis_04_fcitx_x11";
const PRIVATE_BUS: &str = "CS_IME_TEST_PRIVATE_BUS";
const TITLE: &str = cs_testdata::front::entry::TITLE;
const TIMEOUT: Duration = Duration::from_secs(15);

#[test]
#[ignore = "requires Xvfb, xdotool, fcitx5 with Hangul/Mozc/Pinyin, a CJK font and lavapipe"]
fn t_uis_04_fcitx_x11() {
    assert_eq!(
        std::env::var("CS_IME_TEST").as_deref(),
        Ok("1"),
        "set CS_IME_TEST=1"
    );
    if std::env::var_os(PRIVATE_BUS).is_none() {
        let bus_runtime = tempfile::tempdir().unwrap();
        fs::set_permissions(bus_runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new("dbus-run-session")
            .env("XDG_RUNTIME_DIR", bus_runtime.path())
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", TEST, "--nocapture"])
            .env(PRIVATE_BUS, "1")
            .status()
            .expect("start a private D-Bus session");
        assert!(status.success(), "XIM test in private session failed");
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let display_file = root.join("display");
    let mut xvfb = Process::start(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "900x640x24",
                "-nolisten",
                "tcp",
                "-noreset",
                "-extension",
                "GLX",
            ])
            .stdout(fs::File::create(&display_file).unwrap()),
        "Xvfb",
    );
    let display: u32 = until("Xvfb display", || {
        xvfb.alive();
        fs::read_to_string(&display_file).ok()?.trim().parse().ok()
    });
    let session = Session {
        display: format!(":{display}"),
        root,
    };
    session.init();

    let mut fcitx = Process::start(
        session
            .command("fcitx5")
            .args(["-D", "--disable", "cloudpinyin,wayland,waylandim"]),
        "fcitx5",
    );
    until("fcitx5 XIM server", || {
        fcitx.alive();
        let output = session
            .command("xprop")
            .args(["-root", "XIM_SERVERS"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .contains("@server=fcitx")
            .then_some(())
    });

    let report = root.join("report.json");
    let icd = lavapipe();
    let mut client = Process::start(
        session
            .command(env!("CARGO_BIN_EXE_cs-client"))
            .args(["--dev", "--ui-test", "--report"])
            .arg(&report)
            .env("VK_DRIVER_FILES", icd)
            .env("WGPU_BACKEND", "vulkan"),
        "cs-client",
    );
    let window = until("a presented client frame", || {
        client.alive();
        if read_report(&report)?["presented"] != true {
            return None;
        }
        let output = session
            .command("xdotool")
            .args(["search", "--name", &format!("^{TITLE}$")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .map(str::to_owned)
    });
    session.xdotool(&["windowfocus", "--sync", &window]);

    session.click(&window, "100", "96");
    let start = focused(&report, "single")["cursor_area"].clone();
    session.key(&["a"]);
    let typed = until("typed character and caret movement", || {
        let data = read_report(&report)?;
        (data["entries"]["single"]["text"] == "a").then_some(data)
    });
    assert_ne!(typed["cursor_area"], start);
    session.key(&["BackSpace"]);
    session.switch("hangul");
    session.key(&["g", "k", "s", "r", "m", "f", "Return"]);
    committed(&report, "single", "한글");

    session.click(&window, "100", "166");
    focused(&report, "multi");
    session.switch("mozc");
    session.key(&["n", "i", "h", "o", "n", "g", "o", "space", "Return"]);
    committed(&report, "multi", "日本語");

    session.click(&window, "100", "430");
    focused(&report, "limited");
    session.switch("pinyin");
    session.key(&["z", "h", "o", "n", "g", "w", "e", "n", "space"]);
    committed(&report, "limited", "中文");

    session.click(&window, "100", "285");
    let password = focused(&report, "password");
    assert_eq!(password["ime_allowed"], false);
    assert_eq!(password["password_purpose"], true);
    assert!(password["entries"]["password"].get("text").is_none());

    session.click(&window, "100", "355");
    let digits = focused(&report, "digits");
    assert_eq!(digits["ime_allowed"], false);
    assert_eq!(digits["password_purpose"], false);
    session.key(&["q", "4", "2"]);
    until("only ASCII digits committed", || {
        (read_report(&report)?["entries"]["digits"]["text"] == "42").then_some(())
    });
    session.key(&["F10"]);
    let status = until("client exits", || client.0.try_wait().unwrap());
    assert!(status.success(), "client exited with {status}");
}

fn focused(path: &Path, field: &str) -> Value {
    until(field, || {
        let report = read_report(path)?;
        (report["focus"] == field).then_some(report)
    })
}

fn committed(path: &Path, field: &str, expected: &str) {
    let report = until(expected, || {
        let report = read_report(path)?;
        (report["entries"][field]["text"] == expected).then_some(report)
    });
    let entry = &report["entries"][field];
    println!("{field} XIM events {entry}");
    for event in ["starts", "updates", "commits"] {
        assert!(entry[event].as_u64().unwrap_or_default() > 0, "{field}: {report}");
    }
}

fn read_report(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn until<T>(label: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        thread::sleep(Duration::from_millis(30));
    }
}

fn lavapipe() -> PathBuf {
    if let Some(path) = std::env::var_os("CS_IME_VULKAN_ICD") {
        return path.into();
    }
    fs::read_dir("/usr/share/vulkan/icd.d")
        .expect("Vulkan ICDs")
        .filter_map(io::Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("lvp_icd") && name.ends_with(".json"))
        })
        .expect("install lavapipe or set CS_IME_VULKAN_ICD")
}

struct Process(Child);

impl Process {
    fn start(command: &mut Command, label: &str) -> Self {
        Self(
            command
                .spawn()
                .unwrap_or_else(|error| panic!("start {label}: {error}")),
        )
    }

    fn alive(&mut self) {
        assert!(
            self.0.try_wait().unwrap().is_none(),
            "child {} exited early",
            self.0.id()
        );
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session<'a> {
    display: String,
    root: &'a Path,
}

impl Session<'_> {
    fn init(&self) {
        for directory in [
            "config",
            "data",
            "cache",
            "state",
            "runtime",
            "config/fcitx5",
            "config/fcitx5/conf",
        ] {
            fs::create_dir(self.root.join(directory)).unwrap();
        }
        fs::set_permissions(self.root.join("runtime"), fs::Permissions::from_mode(0o700)).unwrap();
        // Advertise XIM preedit callbacks so winit receives the composition itself.
        fs::write(
            self.root.join("config/fcitx5/conf/xim.conf"),
            "UseOnTheSpot=True\n",
        )
        .unwrap();
        fs::write(
            self.root.join("config/fcitx5/profile"),
            "[Groups/0]
Name=Default
Default Layout=us
DefaultIM=hangul

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=hangul
Layout=

[Groups/0/Items/2]
Name=mozc
Layout=

[Groups/0/Items/3]
Name=pinyin
Layout=

[GroupOrder]
0=Default
",
        )
        .unwrap();
    }

    fn command(&self, bin: &str) -> Command {
        let mut command = Command::new(bin);
        command
            .env("DISPLAY", &self.display)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_SESSION_TYPE", "x11")
            .env("LC_ALL", "C.UTF-8")
            .env("XMODIFIERS", "@im=fcitx")
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_RUNTIME_DIR", self.root.join("runtime"))
            .stdin(Stdio::null());
        command
    }

    fn run(&self, program: &str, args: &[&str]) {
        let output = self.command(program).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn xdotool(&self, args: &[&str]) {
        self.run("xdotool", args);
    }

    fn click(&self, window: &str, x: &str, y: &str) {
        self.xdotool(&["mousemove", "--window", window, x, y, "click", "1"]);
    }

    fn key(&self, keys: &[&str]) {
        let mut args = vec!["key", "--delay", "75"];
        args.extend_from_slice(keys);
        self.xdotool(&args);
    }

    fn switch(&self, name: &str) {
        self.run("fcitx5-remote", &["-s", name]);
        self.run("fcitx5-remote", &["-o"]);
        until(name, || {
            let output = self.command("fcitx5-remote").arg("-n").output().unwrap();
            (String::from_utf8_lossy(&output.stdout).trim() == name).then_some(())
        });
    }
}
