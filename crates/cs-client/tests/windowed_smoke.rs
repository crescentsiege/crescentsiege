//! T-GST-01 with authored screen layouts, plus the Linux windowed acceptance walk.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use cs_client::front::{
    FrontOptions, FrontRuntime, Screen, ScreenAction as Action, messages::Credential, roles::FrontContent,
    stub::StubConfig,
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_formats::layout::{self, registry};
use cs_profile::{
    MemorySource, Profile, ProfileSource,
    engine::{engine_tables, profile_schema},
};
use cs_testdata::front::{login, settings};
use cs_ui::BoxAnswer;

const WORLD: &str = "worlds = [{ id = 1, name = 'Fixture world' }]";
const CHARACTER: &str =
    "[[characters]]\nslot = 0\nname = 'Fixture'\nnation = 1\nrace = 1\nclass = 1\nlevel = 2\n";

fn stub(character: bool) -> String {
    let character = if character { CHARACTER } else { "" };
    format!(
        "account = {{ name = '{}', password = '{}' }}\n{WORLD}\n{character}",
        login::ACCOUNT,
        login::PASSWORD,
    )
}

fn fixture(confirm_options: bool, choose_nation: bool) -> MemorySource {
    let mut source = settings::source(8, true, confirm_options).unwrap();
    let get = |id| String::from_utf8(source.read(id, 16_384).unwrap()).unwrap();
    let bindings = "profile/controls/bindings.toml";
    let binding = get(bindings).replace(
        "bind = [",
        "bind = [{ action = 'window:exit_menu', keys = ['F10'] },",
    );
    let settings = cs_profile::engine::settings::FILE;
    let setup = get(settings).replace("exit_menu_options = 'preferences_button'\n", "");
    let windows = get(registry::ASSET_ID)
        + r#"
[splash]
layout = 'ui/splash.cslayout'
[world_entry]
layout = 'ui/world-entry.cslayout'
template = true
[nation_select]
layout = 'ui/nation.cslayout'
[character_select]
layout = 'ui/select.cslayout'
[character_create]
layout = 'ui/create.cslayout'
[loading]
layout = 'ui/loading.cslayout'
"#;
    let nations = if choose_nation { "always" } else { "never" };
    let front = format!(
        "default_nation = 2\nnation_select = '{nations}'\nmusic = 'audio/music.flac'\n[login]\noptions_confirm = {confirm_options}\ntimeout = 0"
    );
    let nations = login::source(true, false)
        .unwrap()
        .read("tables/nations.cstbl", 16_384)
        .unwrap();
    let mut exit = layout::read(&source.read("ui/exit.cslayout", 16_384).unwrap()).unwrap();
    exit.root.rect = [0, 0, 100, 40];
    exit.root.children[0].id = "btn_option".to_owned();
    let mut logout = exit.root.children[0].clone();
    logout.id = "btn_exit".to_owned();
    logout.rect = [50, 0, 100, 40];
    exit.root.children.push(logout);
    source
        .insert("tables/nations.cstbl", nations)
        .insert("ui/exit.cslayout", layout::write(&exit).unwrap())
        .insert(settings, setup)
        .insert(bindings, binding)
        .insert(registry::ASSET_ID, windows)
        .insert("profile/front/front.toml", front)
        .insert("profile/front/splash.toml", login::SPLASH)
        .insert(
            "profile/ui/cursors.toml",
            "[shared]\nnormal = 'default'\nclick = 'pointer'\n[nations.1]\nnormal = 'crosshair'\n[nations.2]\nnormal = 'wait'\n",
        )
        .insert(
            "ui/select.cslayout",
            overlay(&[("btn_new", [0, 0, 80, 30]), ("btn_exit", [90, 0, 170, 30])]),
        )
        .insert("ui/create.cslayout", overlay(&[]))
        .insert("ui/loading.cslayout", overlay(&[]));
    source
}

fn overlay(buttons: &[(&str, [i32; 4])]) -> Vec<u8> {
    let mut layout = String::from(
        "format = 1\ndesign_size = [1024, 768]\n[root]\nkind = 'window'\nrect = [0, 0, 200, 40]\n",
    );
    for (id, rect) in buttons {
        use std::fmt::Write as _;
        writeln!(
            layout,
            "[[root.children]]\nid = '{id}'\nkind = 'button'\nrect = {rect:?}"
        )
        .unwrap();
    }
    layout.into_bytes()
}

#[test]
fn t_gst_01_real_screens_with_authored_layouts_and_local_stub() {
    let source = fixture(true, true);
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let fallback = Profile::defaults(&schema, &tables);
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    let port = StubConfig::parse(stub(false).as_bytes())
        .unwrap()
        .into_port(3, "")
        .unwrap();
    let mut options = FrontOptions::default();
    options.startup.developer = true;
    let mut front = FrontRuntime::new(
        options,
        fallback,
        FrontContent::load(profile, &source),
        Box::new(port),
    )
    .unwrap();
    let mut frames = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        true,
    );
    let mut draw = cs_ui::draw::UiDrawList::default();
    assert_eq!(front.screen(), Screen::Startup);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Startup);
    frames.run(&mut front);
    assert_screen(&front, Screen::Splash, "splash");
    front.draw_ui(&mut draw);
    assert!(!draw.quads.is_empty());

    front.queue_action(Action::SplashSkip);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Splash);
    front.post_box("connection.lost", &[]);
    front.set_ui_input_enabled(false);
    frames.run(&mut front);
    assert_screen(&front, Screen::Login, "login");
    assert!(front.state().boxes.is_empty());
    assert!(front.state().ui_input_enabled);

    login_to_world_list(&mut frames, &mut front);
    advance(&mut frames, &mut front, Screen::NationSelect);
    assert_screen(&front, Screen::NationSelect, "nation_select");
    front.queue_action(Action::NationBack);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::NationSelect);
    frames.run(&mut front);
    assert_screen(&front, Screen::Login, "login");

    login_to_world_list(&mut frames, &mut front);
    advance(&mut frames, &mut front, Screen::NationSelect);
    front.queue_action(Action::NationChoose { nation: 1 });
    frames.run(&mut front);
    front.queue_action(Action::BoxAnswer {
        role: "nation.confirm".into(),
        answer: BoxAnswer::Yes,
        text: None,
    });
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::NationSelect);
    frames.run(&mut front);
    assert_screen(&front, Screen::CharacterSelect, "character_select");
    assert!(front.state().boxes.is_empty());
    assert!(front.state().ui_input_enabled);

    front.queue_action(Action::SelectCreate);
    frames.run(&mut front);
    assert_screen(&front, Screen::CharacterSelect, "character_create");
    front.queue_action(Action::CreateSet {
        race: 1,
        class: 1,
        face: 0,
        hair: 0,
        points: vec![],
        name: "Fixture".into(),
    });
    front.queue_action(Action::CreateSubmit);
    for _ in 0..4 {
        frames.run(&mut front);
    }
    assert!(front.state().slots[0].is_some());
    assert_screen(&front, Screen::CharacterSelect, "character_select");
    front.queue_action(Action::SelectStart);
    advance(&mut frames, &mut front, Screen::Loading);
    assert_screen(&front, Screen::Loading, "loading");
    advance(&mut frames, &mut front, Screen::World);
    assert!(front.state().ui_input_enabled);
    front.queue_action(Action::ExitMenuOpen);
    frames.run(&mut front);
    assert_screen(&front, Screen::World, "exit_menu");
    front.queue_action(Action::ExitMenuReturnToCharacterSelect);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::World);
    advance(&mut frames, &mut front, Screen::CharacterSelect);
    frames.run(&mut front);
    front.queue_action(Action::SelectBack);
    advance(&mut frames, &mut front, Screen::Login);

    login_to_world_list(&mut frames, &mut front);
    advance(&mut frames, &mut front, Screen::CharacterSelect);
    frames.run(&mut front);
    assert_screen(&front, Screen::CharacterSelect, "character_select");
    front.queue_action(Action::SelectDelete);
    frames.run(&mut front);
    assert_eq!(front.state().boxes[0].role, "select.delete_prompt");
    front.queue_action(Action::BoxAnswer {
        role: "select.delete_prompt".into(),
        answer: BoxAnswer::Yes,
        text: Some("Fixture".into()),
    });
    advance(&mut frames, &mut front, Screen::NationSelect);
    assert_screen(&front, Screen::NationSelect, "nation_select");
    front.queue_action(Action::NationBack);
    advance(&mut frames, &mut front, Screen::Login);
    front.queue_action(Action::LoginQuit);
    frames.run(&mut front);
    assert_eq!(front.state().exit_code, Some(0));
}

fn login_to_world_list(frames: &mut FrameLoop, front: &mut FrontRuntime) {
    front.queue_action(Action::LoginSubmit {
        account: Credential(login::ACCOUNT.into()),
        password: Credential(login::PASSWORD.into()),
    });
    for _ in 0..20 {
        frames.run(front);
        if !front.worlds().is_empty() {
            front.queue_action(Action::WorldListConnect { world: 1 });
            return;
        }
    }
    panic!("login failed: {:?}", front.state());
}

fn assert_screen(front: &FrontRuntime, screen: Screen, window: &str) {
    assert_eq!(front.screen(), screen);
    let id = front.ui.windows.named_window(window).unwrap();
    assert!(
        front.ui.windows.window(id).unwrap().tree.root().is_some(),
        "{window}"
    );
    assert!(front.state().visible_windows.iter().any(|name| name == window));
}

fn advance(frames: &mut FrameLoop, front: &mut FrontRuntime, screen: Screen) {
    for _ in 0..130 {
        frames.run(front);
        if front.screen() == screen {
            return;
        }
    }
    panic!("expected {screen:?}, got {:?}", front.state());
}

#[cfg(all(target_os = "linux", feature = "dev"))]
mod windowed {
    use std::{
        collections::BTreeMap,
        fs::{self, File},
        path::{Path, PathBuf},
        process::{Child, Command, ExitStatus},
        thread,
        time::{Duration, Instant},
    };

    use cs_formats::{admitted, strings};
    use cs_pack_core::{
        AssetKind, BlobStore, ClientVersions, Limits, PackageAsset, PackageBuilder, ReleaseIdentity,
        ReleaseManifest, ReleasePackage, Role,
    };
    use cs_platform::window::PixelSize;

    use super::{fixture, stub};
    use cs_profile::ProfileSource;
    use cs_testdata::front::login;

    #[test] // T-GST-01 and T-SET-20 (issue #38).
    #[ignore = "run in 1280x900 Xvfb with xdotool, xprop and VK_DRIVER_FILES set to lavapipe"]
    fn t_gst_01_windowed_release_with_options_and_select_scene() {
        assert!(std::env::var_os("DISPLAY").is_some(), "start under Xvfb");
        assert!(std::env::var_os("VK_DRIVER_FILES").is_some(), "select lavapipe");
        for confirm in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let release = release(root, confirm);
            fs::write(root.join("stub.toml"), format!("{}zone = 1\n", stub(true))).unwrap();
            let mut client = Client::start(root, &release);
            client.wait_for("screen=\"splash\"", Some("windows=[\"splash\"]"));
            // Issue #35 (PLAT-011, REN-002, LAY-050). The first window requests 1280x720.
            // With no window manager it reaches 1280x900 during startup settings. A window
            // manager may apply that size at creation. In either case, front construction
            // must see the actual geometry before the event loop can deliver a resize.
            let log = client.logs();
            assert!(
                log.lines().any(|line| {
                    line.contains("window opened")
                        && (line.contains("width=1280 height=720") || line.contains("width=1280 height=900"))
                }),
                "{log}"
            );
            assert!(
                log.lines().any(|line| {
                    line.contains("front viewport initialized") && line.contains("viewport=[1280, 900]")
                }),
                "{log}"
            );
            let first_surface = log
                .lines()
                .find(|line| line.contains("surface configured"))
                .unwrap();
            assert!(
                first_surface.contains("size=PixelSize { width: 1280, height: 900 }"),
                "{log}"
            );
            let window = String::from_utf8(xdo(&["search", "--onlyvisible", "--name", "^Crescent Siege$"]))
                .unwrap()
                .trim()
                .to_owned();
            let hints = Command::new("xprop")
                .args(["-id", &window, "WM_NORMAL_HINTS"])
                .output()
                .unwrap();
            assert!(hints.status.success());
            let hints = String::from_utf8(hints.stdout).unwrap();
            assert!(hints.contains("minimum size: 1280 by 900"), "{hints}");
            assert!(hints.contains("maximum size: 1280 by 900"), "{hints}");
            xdo(&["windowfocus", "--sync", &window]);
            xdo(&["key", "space"]);
            client.wait_for("screen=\"login\"", Some("music=true"));

            client.click(&window, 35, 120, "login");
            if confirm {
                client.wait_for("screen=\"login\"", Some("\"login.options\""));
                xdo(&["key", "Return"]);
            }
            client.wait_for("screen=\"login\"", Some("\"preferences\""));
            client.click(&window, 60, 170, "login");
            client.wait_for("screen=\"login\"", Some("windows=[\"login\"]"));

            client.click(&window, 30, 20, "login");
            client.wait_for("screen=\"login\"", Some("cursor=Some(Shape(Default))"));
            xdo(&["type", "--clearmodifiers", login::ACCOUNT]);
            xdo(&["key", "Tab"]);
            xdo(&["type", "--clearmodifiers", login::PASSWORD]);
            xdo(&["key", "Return"]);
            client.wait_for_with("screen=\"login\"", Some("\"world_entry\""), || {
                xdo(&["key", "Right"]);
            });
            xdo(&["key", "Return"]);
            client.wait_for(
                "screen=\"character_select\"",
                Some("scene=true cursor=Some(Shape(Crosshair)) music=true"),
            );

            xdo(&["key", "Return"]);
            client.assert_world_viewport(&window, PixelSize::new(1280, 900));
            for [width, height] in [[960, 720], [1024, 800]] {
                xdo(&[
                    "windowsize",
                    "--sync",
                    &window,
                    &width.to_string(),
                    &height.to_string(),
                ]);
                client.assert_world_viewport(&window, PixelSize::new(width, height));
            }
            client.assert_resized_pixels(root, PixelSize::new(1024, 800));
            let log = client.logs();
            assert!(!log.contains("window mode applied plan=Borderless"), "{log}");
            assert_eq!(log.matches("window refused 1280x900").count(), 1, "{log}");
            client.open_exit_menu();
            client.click(&window, 20, 20, "world");
            client.wait_for("screen=\"world\"", Some("\"preferences\""));
            client.click(&window, 60, 170, "world");
            client.wait_for("screen=\"world\"", Some("windows=[]"));
            client.open_exit_menu();
            client.click(&window, 70, 20, "world");
            let status = client.wait_exit();
            assert!(status.success(), "client exited {status}\n{}", client.logs());
        }
    }

    fn release(root: &Path, confirm: bool) -> PathBuf {
        let source = fixture(confirm, false);
        let mut assets = BTreeMap::new();
        for id in source.list("").unwrap() {
            let bytes = source.read(&id, 1 << 20).unwrap();
            if let Some(file) = id
                .strip_prefix("strings/en/")
                .and_then(|name| name.strip_suffix(".toml"))
            {
                let table = strings::parse_source("en", file, &bytes).unwrap();
                assets.insert(
                    strings::asset_path("en", file).unwrap(),
                    (AssetKind::Strings, strings::write(&table).unwrap()),
                );
                continue;
            }
            let kind = if id.starts_with("profile/") {
                AssetKind::Profile
            } else if id.ends_with(".cstbl") {
                AssetKind::Table
            } else if id.ends_with(".cslayout") {
                AssetKind::Layout
            } else if id == "audio/music.flac" {
                AssetKind::Music
            } else {
                assert!(id.ends_with(".flac"), "{id}");
                AssetKind::Sound
            };
            assets.insert(id, (kind, bytes));
        }
        let font = "fonts/squares.ttf";
        let (_, kind, bytes) = cs_testdata::front::layout_preview::assets()
            .unwrap()
            .into_iter()
            .find(|(id, _, _)| *id == font)
            .unwrap();
        assets.insert(font.into(), (kind, bytes));
        assets.insert(
            "profile/ui/fonts.toml".into(),
            (
                AssetKind::Profile,
                format!("[roles.ui]\nregular = '{font}'").into_bytes(),
            ),
        );
        cs_testdata::front::captures::write_content(&root.join("texture-fixture")).unwrap();
        let pixel = fs::read(root.join("texture-fixture/textures/logo.ktx2")).unwrap();
        for image in [
            "unlisted", "logo-1", "logo-2", "logo-3", "logo-4", "logo-5", "mark", "gauge", "thumb",
        ] {
            assets.insert(format!("ui/{image}.ktx2"), (AssetKind::Texture, pixel.clone()));
        }
        // Supply a real terrain and camera to exercise the world renderer in the viewport walk.
        let zone_fixture = root.join("zone-fixture");
        cs_testdata::generate(&zone_fixture).unwrap();
        let zone = cs_pack::load_folder(
            &zone_fixture,
            None,
            &Limits::default(),
            &cs_engine::assets::supported_formats(),
        )
        .unwrap();
        for entry in zone.assets_for(Role::Client).map(|asset| asset.entry()) {
            if matches!(
                entry.kind,
                AssetKind::Zone
                    | AssetKind::Terrain
                    | AssetKind::Environment
                    | AssetKind::Mesh
                    | AssetKind::Texture
            ) || entry.id.as_str() == "tables/zones.cstbl"
            {
                assets.insert(entry.id.to_string(), (entry.kind, zone.read(&entry.id).unwrap()));
            }
        }
        let limits = Limits::default();
        let store = BlobStore::new(root, limits);
        let name = "fixture".parse().unwrap();
        let version = "1.0.0".parse().unwrap();
        let mut builder = PackageBuilder::new(&store, name, version);
        for (id, (kind, bytes)) in &assets {
            builder
                .add_asset(PackageAsset {
                    id: id.parse().unwrap(),
                    kind: *kind,
                    format: admitted::current(kind.as_str()).unwrap(),
                    role: Role::Client,
                    bytes,
                    already_compressed: false,
                })
                .unwrap();
        }
        let (package, manifest_hash) = builder.build().unwrap();
        let manifest = ReleaseManifest::new(
            ReleaseIdentity {
                realm: "fixture".parse().unwrap(),
                channel: "test".parse().unwrap(),
                release: 4.try_into().unwrap(),
            },
            time::OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: package.name().clone(),
                version: package.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: "0.1.0".parse().unwrap(),
                recommended: "0.1.0".parse().unwrap(),
            },
        )
        .unwrap();
        let path = root.join("test.release");
        fs::write(&path, manifest.encode_zstd(&limits).unwrap()).unwrap();
        path
    }

    fn xdo(args: &[&str]) -> Vec<u8> {
        let result = Command::new("xdotool").args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    struct Client {
        process: Child,
        log: PathBuf,
        observed: usize,
    }

    impl Client {
        fn start(root: &Path, release: &Path) -> Self {
            let log = root.join("client.log");
            let file = File::create(&log).unwrap();
            // Exercise CPAL without requiring a working sound server or playing through speakers.
            let alsa = root.join("alsa.conf");
            fs::write(&alsa, "pcm.!default { type null }\n").unwrap();
            let process = Command::new(env!("CARGO_BIN_EXE_cs-client"))
                .arg("--content")
                .arg(release)
                .arg("--front-stub")
                .arg(root.join("stub.toml"))
                .args([
                    "--set",
                    "log.level=debug",
                    "--setting",
                    "video.resolution=[1280,900]",
                    "--setting",
                    "ui.scale=1.0",
                ])
                .env("XDG_CONFIG_HOME", root.join("settings"))
                .env("XDG_CACHE_HOME", root.join("cache"))
                .env("XDG_DATA_HOME", root.join("data"))
                .env("XDG_STATE_HOME", root.join("state"))
                .env("XDG_PICTURES_DIR", root.join("pictures"))
                .env("ALSA_CONFIG_PATH", &alsa)
                .env("WGPU_BACKEND", "vulkan")
                .env_remove("WAYLAND_DISPLAY")
                .stdout(file.try_clone().unwrap())
                .stderr(file)
                .spawn()
                .unwrap();
            Self {
                process,
                log,
                observed: 0,
            }
        }

        fn logs(&self) -> String {
            fs::read_to_string(&self.log).unwrap()
        }

        fn wait_for(&mut self, screen: &str, detail: Option<&str>) {
            self.wait_for_with(screen, detail, || {});
        }

        fn open_exit_menu(&mut self) {
            // The world bindings sample keys once per frame.
            xdo(&["keydown", "F10"]);
            self.wait_for("screen=\"world\"", Some("\"exit_menu\""));
            xdo(&["keyup", "F10"]);
        }

        fn assert_world_viewport(&mut self, window: &str, size: PixelSize) {
            let PixelSize { width, height } = size;
            let geometry = String::from_utf8(xdo(&["getwindowgeometry", "--shell", window])).unwrap();
            assert!(geometry.lines().any(|line| line == format!("WIDTH={width}")));
            assert!(geometry.lines().any(|line| line == format!("HEIGHT={height}")));
            let detail = format!("music=false viewport=[{width}, {height}] scene_size=Some({size:?})");
            self.wait_for("screen=\"world\"", Some(&detail));
            let log = self.logs();
            assert!(
                log.lines().any(|line| {
                    line.contains("surface configured") && line.contains(&format!("size={size:?}"))
                }),
                "{log}"
            );
            let aspect = log
                .lines()
                .rev()
                .find_map(|line| {
                    line.contains("screen=\"world\"").then_some(())?;
                    let (_, aspect) = line.split_once(&format!("{detail} camera_aspect=Some("))?;
                    aspect.split_once(')')?.0.parse::<f32>().ok()
                })
                .unwrap_or_else(|| panic!("missing world camera aspect\n{log}"));
            assert!(
                (aspect - width as f32 / height as f32).abs() < 0.0001,
                "{aspect} for {size:?}"
            );
        }

        fn assert_resized_pixels(&mut self, root: &Path, size: PixelSize) {
            let screenshots = root.join("pictures/Crescent Siege");
            fs::create_dir_all(&screenshots).unwrap();
            xdo(&["keydown", "Shift_L", "c"]);
            let deadline = Instant::now() + Duration::from_secs(10);
            let path = loop {
                if let Some(path) = fs::read_dir(&screenshots)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.extension().is_some_and(|extension| extension == "png"))
                {
                    break path;
                }
                assert!(
                    Instant::now() < deadline,
                    "screenshot did not arrive\n{}",
                    self.logs()
                );
                thread::sleep(Duration::from_millis(25));
            };
            xdo(&["keyup", "c", "Shift_L"]);
            let (frame, _) = cs_engine::capture::images::read_png(&path).unwrap();
            assert_eq!((frame.width, frame.height), (size.width, size.height));
            let row_bytes = size.width as usize * 4;
            let bottom = frame.rgba.chunks_exact(row_bytes).last().unwrap();
            for (edge, pixels) in [
                (
                    "bottom",
                    bottom
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|pixel| &pixel[..])
                        .collect::<Vec<_>>(),
                ),
                (
                    "right",
                    frame
                        .rgba
                        .chunks_exact(row_bytes)
                        .map(|row| &row[row_bytes - 4..])
                        .collect(),
                ),
            ] {
                let drawn = pixels.iter().filter(|pixel| pixel[..3] != [0, 0, 0]).count();
                assert!(
                    drawn > pixels.len() * 9 / 10,
                    "unused {edge} band in the resized frame"
                );
            }
        }

        fn click(&mut self, window: &str, x: u32, y: u32, screen: &str) {
            xdo(&["mousemove", "--window", window, &x.to_string(), &y.to_string()]);
            xdo(&["mousedown", "1"]);
            self.wait_for(&format!("screen={screen:?}"), Some("cursor=Some(Shape(Pointer))"));
            xdo(&["mouseup", "1"]);
        }

        fn wait_for_with(&mut self, screen: &str, detail: Option<&str>, mut pending: impl FnMut()) {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let log = self.logs();
                let lines = log.lines().collect::<Vec<_>>();
                for (index, line) in lines.iter().enumerate().skip(self.observed) {
                    if line.contains("front frame presented")
                        && line.contains(screen)
                        && detail.is_none_or(|detail| line.contains(detail))
                    {
                        self.observed = index + 1;
                        return;
                    }
                }
                assert!(
                    self.process.try_wait().unwrap().is_none() && Instant::now() < deadline,
                    "waiting for {screen} {detail:?}\n{log}"
                );
                pending();
                thread::sleep(Duration::from_millis(25));
            }
        }

        fn wait_exit(&mut self) -> ExitStatus {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(status) = self.process.try_wait().unwrap() {
                    return status;
                }
                assert!(Instant::now() < deadline, "client did not exit\n{}", self.logs());
                thread::sleep(Duration::from_millis(25));
            }
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}
