//! Integration tests for `cs-viewer`: configuration CLI (ARCH-060..062), unsigned and verified
//! package opening (PKG-040..044, PKG-072), camera TOML loading, and windowed `--smoke-test`.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{self, BufReader};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_formats::character::descriptor;
use cs_formats::table::{
    NoResolver,
    source::{self, SourceFormat, SourceOptions},
};
use cs_pack_core::{
    AssetKind, BlobStore, Channel, ClientVersions, FolderRules, Limits, PackageAsset, PackageBuilder,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, sign_release,
};
use cs_profile::engine::{engine_tables, items, looks, profile_schema};
use cs_profile::{FolderSource, Profile};
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

const VIEWER_BIN: &str = env!("CARGO_BIN_EXE_cs-viewer");
/// Serializes `xvfb-run -a` invocations so concurrent tests do not race for display `:99`.
static GUI_TEST_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    root: TempDir,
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
                root,
                executable: PathBuf::from(VIEWER_BIN),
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
            let src = Path::new(VIEWER_BIN);
            let file_name = src.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "viewer binary has no file name")
            })?;
            let dst = root.path().join(file_name);
            if fs::hard_link(src, &dst).is_err() {
                fs::copy(src, &dst)?;
            }
            fs::write(root.path().join("portable.toml"), "")?;
            let settings_dir = root.path().join("settings");
            let logs_dir = root.path().join("logs");
            Ok(Self {
                root,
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

    fn write_viewer_toml(&self, contents: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.settings_dir)?;
        let path = self.settings_dir.join("viewer.toml");
        fs::write(&path, contents)?;
        Ok(path)
    }

    fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    fn apply_env(&self, cmd: &mut Command) {
        for key in [
            "CS_LOG_LEVEL",
            "CS_LOG_FILTER",
            "CS_LOG_MAX_FILES",
            "CS_LOG_MAX_FILE_MIB",
            "CS_WINDOW_WIDTH",
            "CS_WINDOW_HEIGHT",
            "CS_WINDOW_MODE",
            "CS_FRAME_MAX_STEP_MS",
            "CS_FRAME_VSYNC",
            "CS_FRAME_FPS_CAP",
            "CS_PACK_MAX_ASSET_SIZE",
            "CS_PACK_MAX_MANIFEST_SIZE",
            "CS_PACK_MAX_ASSETS_PER_PACKAGE",
            "CS_PACK_MAX_PACKAGES_PER_RELEASE",
            "CS_VIEWER_GRID_HALF_EXTENT",
            "CS_VIEWER_FLY_SPEED",
            "RUST_LOG",
        ] {
            cmd.env_remove(key);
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
    }

    fn cli_command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        self.apply_env(&mut cmd);
        cmd
    }

    /// Runs `cs-viewer` with a window, wrapping in `xvfb-run -a` on headless Linux.
    fn gui_command(&self) -> Command {
        #[cfg(target_os = "linux")]
        {
            let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
                || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            if !has_display {
                let mut cmd = Command::new("xvfb-run");
                cmd.arg("-a").arg(&self.executable);
                self.apply_env(&mut cmd);
                return cmd;
            }
        }
        self.cli_command()
    }
}

/// Builds a minimal package store via `cs_pack_core` with a `raw` asset and a `mesh` asset.
fn build_tiny_package(store_dir: &Path, signed: bool) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    let meshes = cs_testdata::build_files()?;
    let mesh = meshes
        .get("meshes/attrs_pos_only.glb")
        .ok_or("missing synthetic mesh")?;
    build_tiny_package_with_mesh(store_dir, signed, mesh)
}

fn build_tiny_package_with_mesh(
    store_dir: &Path,
    signed: bool,
    mesh: &[u8],
) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    fs::create_dir_all(store_dir)?;
    let store = BlobStore::new(store_dir, Limits::default());
    let mut builder = PackageBuilder::new(&store, "viewer.smoke".parse()?, Version::new(0, 1, 0));
    builder.add_asset(PackageAsset {
        id: "tools/note.bin".parse()?,
        kind: AssetKind::Raw,
        format: 1,
        role: Role::Both,
        bytes: b"synthetic viewer raw asset",
        already_compressed: false,
    })?;
    builder.add_asset(PackageAsset {
        id: "meshes/box.glb".parse()?,
        kind: AssetKind::Mesh,
        format: 1,
        role: Role::Client,
        bytes: mesh,
        already_compressed: false,
    })?;
    let (manifest, manifest_hash) = builder.build()?;

    let frame = write_release(store_dir, &manifest, manifest_hash)?;
    let channels_dir = store_dir.join("channels");

    if signed {
        let secret = SecretKey::generate()?;
        let sig = sign_release(&frame, &[&secret])?;
        fs::write(channels_dir.join("live.release.sig"), sig)?;
        let pubkey = secret.public_key();
        let realm_toml = format!(
            concat!(
                "id = \"viewer-test\"\n",
                "name = \"Viewer Test Realm\"\n",
                "content_url = \"https://content.example.invalid\"\n",
                "content_keys = [{{ id = \"{}\", key = \"{}\" }}]\n",
                "build_url = \"https://builds.example.invalid\"\n",
                "build_keys = []\n",
                "channel = \"live\"\n",
                "[login]\n",
                "host = \"127.0.0.1\"\n",
                "port = 15100\n",
            ),
            pubkey.id(),
            STANDARD.encode(pubkey.as_bytes()),
        );
        let realm_path = store_dir.join("viewer-test.csrealm");
        fs::write(&realm_path, realm_toml)?;
        Ok(Some(realm_path))
    } else {
        Ok(None)
    }
}

fn write_release(
    store_dir: &Path,
    manifest: &cs_pack_core::PackageManifest,
    manifest_hash: cs_pack_core::BlobHash,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "viewer-test".parse()?,
            channel: Channel::default(),
            release: NonZeroU64::MIN,
        },
        OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash,
        }],
        ClientVersions {
            minimum: Version::new(0, 0, 0),
            recommended: Version::new(0, 0, 0),
        },
    )?;
    let frame = release.encode_zstd(&Limits::default())?;
    let channels_dir = store_dir.join("channels");
    fs::create_dir_all(&channels_dir)?;
    fs::write(channels_dir.join("live.release"), &frame)?;
    Ok(frame)
}

#[test]
fn t_arch_06_config_schema_and_dump_precedence() {
    let env = TestEnv::new().unwrap();

    let schema_out = env.cli_command().args(["config", "schema"]).output().unwrap();
    assert_eq!(
        schema_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&schema_out.stderr)
    );
    let schema = String::from_utf8(schema_out.stdout).unwrap();
    assert!(schema.contains("log.level"), "schema:\n{schema}");
    assert!(schema.contains("viewer.grid_half_extent"), "schema:\n{schema}");

    env.write_viewer_toml("[log]\nlevel = \"warn\"\n[viewer]\ngrid_half_extent = 12\n")
        .unwrap();
    let dump_out = env
        .cli_command()
        .args(["config", "dump", "--set", "log.level=debug"])
        .output()
        .unwrap();
    assert_eq!(
        dump_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&dump_out.stderr)
    );
    let dump = String::from_utf8(dump_out.stdout).unwrap();
    assert!(
        dump.contains("log.level = \"debug\" [flag --set]"),
        "dump:\n{dump}"
    );
    assert!(
        dump.contains("viewer.grid_half_extent = 12 [file "),
        "dump:\n{dump}"
    );
    assert!(
        !env.logs_dir().exists(),
        "config commands must not create logs directory"
    );
}

#[test]
fn t_viewer_unsigned_smoke_test_30_frames() {
    gpu_test("t_viewer_unsigned_smoke_test_30_frames", || {
        let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = TestEnv::new().unwrap();
        let store_dir = env.root.path().join("store");
        build_tiny_package(&store_dir, false).unwrap();

        let output = env
            .gui_command()
            .arg(&store_dir)
            .args(["--unsigned", "--smoke-test", "30"])
            .output()
            .unwrap();

        assert_eq!(
            output.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("smoke test passed: 30 frames rendered"),
            "stdout:\n{stdout}"
        );

        let log_text = fs::read_to_string(latest_viewer_log(env.logs_dir())).unwrap();
        assert!(
            log_text.contains("opening unsigned release without signature verification"),
            "expected unsigned warning in log:\n{log_text}"
        );
        assert!(
            log_text.contains("meshes/box.glb"),
            "expected smoke test to select first mesh in log:\n{log_text}"
        );
    });
}

#[test]
fn t_pkg_07_viewer_opens_a_mesh_from_a_folder_with_provenance_sidecars() {
    gpu_test(
        "t_pkg_07_viewer_opens_a_mesh_from_a_folder_with_provenance_sidecars",
        || {
            let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let env = TestEnv::new().unwrap();
            let folder = env.root.path().join("source");
            let files = cs_testdata::build_files().unwrap();
            let mesh = "meshes/attrs_pos_only.glb";
            for id in [mesh, "package.toml", "profile/profile.toml", "profile/looks.toml"] {
                let path = folder.join(id);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, &files[id]).unwrap();
            }
            fs::create_dir(folder.join("tables")).unwrap();
            fs::write(
                folder.join("tables/sound.toml"),
                "[[row]]\nid = 1\nkind = 'positional'\nmax_instances = 0\n",
            )
            .unwrap();
            for dir in ["", "meshes", "profile", "tables"] {
                fs::write(folder.join(dir).join("provenance.toml"), "ignored metadata").unwrap();
            }

            let stdout = assert_success(
                env.gui_command()
                    .arg("--content")
                    .arg(&folder)
                    .args(["--smoke-test", "1"])
                    .output()
                    .unwrap(),
            );
            assert!(
                stdout.contains("smoke test passed: 1 frames rendered"),
                "{stdout}"
            );
            let log = fs::read_to_string(latest_viewer_log(env.logs_dir())).unwrap();
            assert!(log.contains(mesh), "{log}");
            for path in ["blobs", "channels", "packages"] {
                assert!(!folder.join(path).exists());
                assert!(!env.root.path().join(path).exists());
            }

            let (_, manifest) = build_world_release(&folder, env.root.path().join("store"));
            let ids: Vec<_> = manifest.assets().iter().map(|asset| asset.id.as_str()).collect();
            assert_eq!(
                ids,
                [
                    mesh,
                    "profile/looks.toml",
                    "profile/profile.toml",
                    "tables/sound.cstbl"
                ]
            );
        },
    );
}

// spec#60 (STR-005, PKG-031): a package with one compiled strings asset opens in the viewer. The packer writes
// the strings asset at the version the shared admitted table gives, and the viewer admits it.
#[test]
fn spec_60_viewer_renders_a_folder_package_with_strings() {
    gpu_test("spec_60_viewer_renders_a_folder_package_with_strings", || {
        let env = TestEnv::new().unwrap();
        let folder = env.root.path().join("source");
        let files = cs_testdata::build_files().unwrap();
        let mesh = "meshes/attrs_pos_only.glb";
        for id in [mesh, "package.toml", "profile/profile.toml", "profile/looks.toml"] {
            let path = folder.join(id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &files[id]).unwrap();
        }
        fs::create_dir_all(folder.join("tables")).unwrap();
        fs::write(
            folder.join("tables/sound.toml"),
            "[[row]]\nid = 1\nkind = 'positional'\nmax_instances = 0\n",
        )
        .unwrap();
        fs::create_dir_all(folder.join("strings/en")).unwrap();
        fs::write(
            folder.join("strings/en/sample.toml"),
            "\"sample.title\" = \"Sample\"\n",
        )
        .unwrap();

        let dir = env.root.path().join("shots");
        let summary = assert_success(
            env.cli_command()
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .arg("--content")
                .arg(&folder)
                .args(["--render-all", "--out-dir"])
                .arg(&dir)
                .args(["--set", "window.width=128", "--set", "window.height=96"])
                .output()
                .unwrap(),
        );
        assert!(
            summary.contains("render-all: 1 assets rendered, 0 failed"),
            "{summary}"
        );
        read_png(&dir.join(format!("{mesh}.png")));

        // The built package records the strings asset at the shared table's version.
        let (_, manifest) = build_world_release(&folder, env.root.path().join("store"));
        let strings = manifest
            .assets()
            .iter()
            .find(|asset| asset.id.as_str() == "strings/en/sample.csstr")
            .expect("compiled strings asset");
        assert_eq!(strings.format, cs_formats::admitted::current("strings").unwrap());
        assert_eq!(strings.format, 1);
    });
}

#[test]
fn t_viewer_verified_release_and_camera_file_smoke_test() {
    gpu_test("t_viewer_verified_release_and_camera_file_smoke_test", || {
        let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = TestEnv::new().unwrap();
        let store_dir = env.root.path().join("signed-store");
        let realm_file = build_tiny_package(&store_dir, true).unwrap().unwrap();

        let cam_path = env.root.path().join("shot.toml");
        fs::write(
            &cam_path,
            concat!(
                "mode = \"orbit\"\n",
                "position = [0.0, 2.0, -5.0]\n",
                "target = [0.0, 0.5, 0.0]\n",
                "up = [0.0, 1.0, 0.0]\n",
                "distance = 6.0\n",
                "yaw = 0.0\n",
                "pitch = -0.25\n",
                "fov_y_deg = 50.0\n",
                "near = 0.1\n",
                "far = 500.0\n",
            ),
        )
        .unwrap();

        let output = env
            .gui_command()
            .arg(&store_dir)
            .arg("--channel")
            .arg("live")
            .arg("--realm-file")
            .arg(&realm_file)
            .arg("--camera")
            .arg(&cam_path)
            .args(["--smoke-test", "5"])
            .output()
            .unwrap();

        assert_eq!(
            output.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let log_text = fs::read_to_string(latest_viewer_log(env.logs_dir())).unwrap();
        assert!(
            log_text.contains("opened verified content release"),
            "expected verified log line:\n{log_text}"
        );
        assert!(
            log_text.contains("loaded camera state"),
            "expected camera load log line:\n{log_text}"
        );
    });
}

#[test]
fn t_viewer_rejects_invalid_camera_and_missing_trust_mode() {
    let env = TestEnv::new().unwrap();
    let store_dir = env.root.path().join("store");
    build_tiny_package(&store_dir, false).unwrap();

    // Neither --realm-file nor --unsigned fails with usage code 2.
    let no_mode = env.cli_command().arg(&store_dir).output().unwrap();
    assert_eq!(no_mode.status.code(), Some(2));

    // Malformed camera TOML fails cleanly (ARCH-121, no panic).
    let bad_cam = env.root.path().join("bad-camera.toml");
    fs::write(&bad_cam, "mode = \"orbit\"\ndistance = -10.0\n").unwrap();
    let bad_out = env
        .cli_command()
        .arg(&store_dir)
        .arg("--unsigned")
        .arg("--camera")
        .arg(&bad_cam)
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
}

fn build_synthetic_package(root: &Path) -> (PathBuf, cs_testdata::Inventory) {
    let folder = root.join("source");
    let inventory = cs_testdata::generate(&folder).unwrap();
    let assets = inventory.assets.iter().map(String::as_str);
    (pack_synthetic_assets(root, assets), inventory)
}

fn pack_synthetic_assets<'a>(root: &Path, paths: impl IntoIterator<Item = &'a str>) -> PathBuf {
    let folder = root.join("source");
    let store_dir = root.join("store");
    let store = BlobStore::new(&store_dir, Limits::default());
    let mut builder = PackageBuilder::new(
        &store,
        cs_testdata::PACKAGE_NAME.parse().unwrap(),
        cs_testdata::PACKAGE_VERSION.parse().unwrap(),
    );
    let profile = Profile::load(
        &FolderSource::new(&folder),
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
    )
    .unwrap();
    builder.set_profile_api(profile.manifest().map(|manifest| manifest.profile_api.major));
    let rules = FolderRules::default();
    let mut assets = Vec::new();
    for path in paths {
        let mut id = path.parse().unwrap();
        let mut bytes = fs::read(folder.join(path)).unwrap();
        let kind = rules.kind_for(&id).unwrap();
        let mut role = rules.role_for(&id);
        if kind == AssetKind::Table {
            let name = path
                .strip_prefix("tables/")
                .unwrap()
                .strip_suffix(".toml")
                .unwrap();
            bytes = source::compile_format(
                profile.tables().schema(name).unwrap(),
                path,
                &bytes,
                SourceFormat::Toml,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap()
            .bytes;
            id = cs_profile::compiled_table_id(name).parse().unwrap();
            if matches!(name, items::ITEM_LOOKS | looks::LOOKS | "effects" | "sound") {
                role = Role::Client;
            }
        }
        assets.push((id, kind, role, bytes));
    }
    for (id, kind, role, bytes) in &assets {
        let format = match kind {
            AssetKind::Plug => cs_formats::character::plug::FORMAT_VERSION,
            AssetKind::Table => u32::from(cs_formats::table::FORMAT_VERSION),
            _ => 1,
        };
        builder
            .add_asset(PackageAsset {
                role: *role,
                id: id.clone(),
                kind: *kind,
                format,
                bytes,
                already_compressed: false,
            })
            .unwrap();
    }
    let (manifest, hash) = builder.build().unwrap();
    write_release(&store_dir, &manifest, hash).unwrap();
    store_dir
}

fn assert_success(output: std::process::Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn read_png(path: &Path) -> cs_render::RgbaImage {
    let decoder = png::Decoder::new(BufReader::new(
        fs::File::open(path).unwrap_or_else(|e| panic!("{path:?}: {e}")),
    ));
    let mut reader = decoder.read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    rgba.truncate(info.buffer_size());
    let image = cs_render::RgbaImage {
        width: info.width,
        height: info.height,
        rgba,
    };
    assert!(
        image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| Some(pixel) != image.rgba.first_chunk::<4>()),
        "flat PNG: {path:?}"
    );
    image
}

// M1 exit test and REN-061. Every resolved mesh, shape and character yields non-flat PNGs.
#[test]
fn m1_render_all_synthetic_release() {
    gpu_test("m1_render_all_synthetic_release", || {
        let env = TestEnv::new().unwrap();
        let (store, inventory) = build_synthetic_package(env.root.path());
        let dir = env.root.path().join("shots");
        let summary = assert_success(
            env.cli_command()
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .arg(&store)
                .args(["--unsigned", "--render-all", "--out-dir"])
                .arg(&dir)
                .args(["--set", "window.width=288", "--set", "window.height=216"])
                .output()
                .unwrap(),
        );
        let count = inventory.counts.get("mesh").copied().unwrap()
            + inventory.counts.get("character").copied().unwrap();
        assert!(
            summary.contains(&format!("render-all: {count} assets rendered, 0 failed")),
            "{summary}"
        );
        let rules = FolderRules::default();
        for path in inventory.assets {
            let id = path.parse().unwrap();
            match rules.kind_for(&id).unwrap() {
                AssetKind::Mesh => {
                    read_png(&dir.join(format!("{path}.png")));
                }
                AssetKind::Character => {
                    let clips =
                        fs::read(env.root.path().join("source/characters/hero/hero.csclips")).unwrap();
                    for (i, _) in cs_formats::character::clips::parse(&clips)
                        .unwrap()
                        .clips()
                        .iter()
                        .enumerate()
                    {
                        for sample in ["start", "middle", "end"] {
                            read_png(&dir.join(format!("{path}/clip-{i:04}-{sample}.png")));
                        }
                    }
                }
                _ => {}
            }
        }
    });
}

// ARCH-121 and M1. A malformed mesh reports its ID and makes the batch fail.
#[test]
fn m1_render_all_reports_invalid_geometry() {
    gpu_test("m1_render_all_reports_invalid_geometry", || {
        let env = TestEnv::new().unwrap();
        let store = env.root.path().join("store");
        build_tiny_package_with_mesh(&store, false, b"invalid glb").unwrap();
        let out = env.root.path().join("shots");
        let output = env
            .cli_command()
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .arg(&store)
            .args(["--unsigned", "--render-all", "--out-dir"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stdout).contains("0 assets rendered, 1 failed, 0 PNGs"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("failed meshes/box.glb:"));
        assert!(!out.join("meshes/box.glb.png").exists());
    });
}

// T-REF-01. Render the same fixed scene in two fresh processes and compare all pixels.
#[test]
fn t_ref_01_capture_is_exact_and_respects_viewport() {
    gpu_test("t_ref_01_capture_is_exact_and_respects_viewport", || {
        let env = TestEnv::new().unwrap();
        let (store, _) = build_synthetic_package(env.root.path());
        let capture = env.root.path().join("capture.toml");
        fs::write(
            &capture,
            r##"
id = "viewer/synthetic"
kind = "screenshot"

[camera]
position = [2.0, 1.5, 5.0]
target = [0.0, 0.7, 0.0]
up = [0.0, 1.0, 0.0]
fov_y_deg = 45.0
near = 0.05
far = 100.0

[viewport]
width = 311
height = 203

[settings.video]
brightness = 1.1
texture_quality = "high"

[settings.debug]
bounds = true
wireframe = true
normals = true
collision = true

[scene]
clear_colour = "#223344"
global_ambient = [0.5, 0.5, 0.5]
fog = false

[[scene.lights]]
type = "directional"
direction = [0.5, -1.0, -1.0]
diffuse = [0.7, 0.6, 0.5]

[[scene.objects]]
asset = "characters/hero/hero.cschr"
clip = "attack"
frame = 81.0
time = 0.3

[scene.objects.equipment.parts]
head = "characters/hero/upper.part.glb"

[[scene.objects]]
asset = "meshes/shape_banner.glb"
position = [-1.5, 0.0, 0.0]
time = 0.5

[[scene.objects]]
asset = "characters/hero/hero.cschr"
position = [1.5, 0.0, 0.0]
pose = "bind"
"##,
        )
        .unwrap();
        let images = ["a.png", "b.png"].map(|name| {
            let out = env.root.path().join(name);
            assert_success(
                env.cli_command()
                    .env_remove("DISPLAY")
                    .env_remove("WAYLAND_DISPLAY")
                    .arg(&store)
                    .args(["--unsigned", "--capture"])
                    .arg(&capture)
                    .arg("--out")
                    .arg(&out)
                    .output()
                    .unwrap(),
            );
            read_png(&out)
        });
        let [a, b] = images;
        assert_eq!((a.width, a.height), (311, 203));
        let tolerance = cs_render::testing::Tolerance {
            min_matching_percent: 100,
            max_channel_error: 0,
            max_mean_channel_error: 0,
        };
        let comparison = cs_render::testing::compare(&a, &b, tolerance).unwrap();
        assert!(comparison.matches, "{comparison:?}");
    });
}

// Same watchdog pattern as cs-render's GPU integration suite.
fn gpu_test(name: &str, body: impl FnOnce() + Send + 'static) {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    let (done, finished) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            body();
            let _ = done.send(());
        })
        .unwrap();
    match finished.recv_timeout(Duration::from_secs(120)) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(RecvTimeoutError::Timeout) => panic!("GPU test {name} did not finish within 120 seconds"),
    }
}

const EXACT_TOLERANCE: &str =
    r#"tolerance = { channel = 0, within = 1, mean = 0, reason = "Synthetic renders must match exactly" }"#;

const CAPTURE_VIEW: &str = r##"
[camera]
position = [2.0, 1.5, 5.0]
look_at = [0.0, 0.7, 0.0]
up = [0.0, 1.0, 0.0]
vertical_fov_deg = 45.0
near = 0.05
far = 100.0

[viewport]
width = 160
height = 120

[settings]
"video.brightness" = 1.1
"video.texture_quality" = "high"
"effects.weapon_effects" = false
"audio.volume_master" = { future = true }

[scene]
clear_colour = "#223344"
global_ambient = [0.5, 0.5, 0.5]
fog = false

[[scene.lights]]
type = "directional"
direction = [0.5, -1.0, -1.0]
diffuse = [0.7, 0.6, 0.5]
"##;

const PROFILE_OVERRIDES: [&str; 6] = [
    "--profile-set",
    "render.normalize_normals=false",
    "--profile-set",
    "render.lod_bias=-1",
    "--profile-set",
    "render.pixel_center_offset=0.5",
];

fn shot_manifest(id: &str, object: &str) -> String {
    format!(
        "id = {id:?}\nkind = \"screenshot\"\nfuture_flag = true\n{EXACT_TOLERANCE}\n{CAPTURE_VIEW}\n[[scene.objects]]\n{object}\nequipment = []\n"
    )
}

fn actor(clip: u32, frame: u32, time: Option<f64>, once: bool) -> String {
    let mut fields = format!("asset = \"characters/hero/hero.cschr\"\nclip = {clip}\nframe = {frame}");
    if let Some(time) = time {
        fields.push_str(&format!("\ntime = {time:.16}"));
    }
    if once {
        fields.push_str("\nplay = \"once\"");
    }
    fields
}

fn reproduce(env: &TestEnv, store: &Path, manifest: &Path, image: &Path, overrides: &[&str]) {
    assert_success(
        env.cli_command()
            .arg(store)
            .args(["--unsigned", "--capture"])
            .arg(manifest)
            .arg("--out")
            .arg(image)
            .args(overrides)
            .output()
            .unwrap(),
    );
}

fn capture_folder(root: &Path, name: &str, manifest: &str) -> PathBuf {
    let folder = root.join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capture.toml"), manifest).unwrap();
    folder
}

fn runner(env: &TestEnv, store: &Path, root: &Path, out: &Path) -> Command {
    let mut cmd = env.cli_command();
    cmd.arg(store)
        .args(["--unsigned", "--run-captures"])
        .arg(root)
        .arg("--report")
        .arg(out)
        .args(PROFILE_OVERRIDES);
    cmd
}

const SYNTHETIC_PLAYER: &str = "looks/1.cschr";

fn generate_looks_fixture(folder: &Path) -> Vec<String> {
    let inventory = cs_testdata::generate_with_looks(folder).unwrap();
    fs::write(
        folder.join("profile/looks.toml"),
        format!(
            "part_slots = [\"lower\", \"upper\", \"face\", \"hair\"]\nplug_slots = {:?}\n",
            cs_testdata::PLUG_SLOTS
        ),
    )
    .unwrap();
    inventory.assets
}

fn bind_actor(asset: &str) -> String {
    format!("asset = {asset:?}\npose = \"bind\"")
}

// T-REF-01 / REF-013 / ITM-073. Author the expected parts directly and render them in capture mode.
#[test]
fn t_ref_01_runner_matches_dressed_player() {
    gpu_test("t_ref_01_runner_matches_dressed_player", || {
        let env = TestEnv::new().unwrap();
        let folder = env.root.path().join("source");
        let mut assets = generate_looks_fixture(&folder);
        let player_path = folder.join(SYNTHETIC_PLAYER);
        let mut player = descriptor::parse(&fs::read(&player_path).unwrap()).unwrap();
        // The generated default face renders like face00. Leave it empty so 0/0 visibly dresses it.
        player.parts.remove("face").unwrap();
        fs::write(player_path, player.to_toml()).unwrap();

        let cases = [
            (
                0,
                0,
                "looks/parts/face00.part.glb",
                Some("looks/parts/hair00.part.glb"),
            ),
            (
                7,
                7,
                "looks/parts/face07.part.glb",
                Some("looks/parts/hair07.part.glb"),
            ),
            (0, 100, "looks/parts/face00.part.glb", None),
        ];
        let references = cases.map(|(face, hair, face_part, hair_part)| {
            let asset = format!("looks/reference-{face}-{hair}.cschr");
            let mut reference = player.clone();
            reference.parts.insert("face".into(), face_part.into());
            if let Some(part) = hair_part {
                reference.parts.insert("hair".into(), part.into());
            } else {
                reference.parts.remove("hair").unwrap();
            }
            fs::write(folder.join(&asset), reference.to_toml()).unwrap();
            assets.push(asset.clone());
            (face, hair, asset)
        });
        let store = pack_synthetic_assets(env.root.path(), assets.iter().map(String::as_str));
        let root = env.root.path().join("captures");
        let out = env.root.path().join("report");
        let reference_manifest = env.root.path().join("reference.toml");
        let undressed = env.root.path().join("undressed.png");
        let actor = bind_actor(SYNTHETIC_PLAYER);
        fs::write(&reference_manifest, shot_manifest("viewer/undressed", &actor)).unwrap();
        reproduce(&env, &store, &reference_manifest, &undressed, &PROFILE_OVERRIDES);
        let undressed = read_png(&undressed).rgba;

        let [base, variant, no_hair] = references.map(|(face, hair, reference)| {
            let id = format!("viewer/dressed-{face}-{hair}");
            let capture = capture_folder(
                &root,
                &id,
                &shot_manifest(&id, &format!("{actor}\nface = {face}\nhair = {hair}")),
            );
            fs::write(&reference_manifest, shot_manifest(&id, &bind_actor(&reference))).unwrap();
            let expected = capture.join("expected.png");
            reproduce(&env, &store, &reference_manifest, &expected, &PROFILE_OVERRIDES);
            let pixels = read_png(&expected).rgba;
            assert_ne!(pixels, undressed, "{id} should visibly dress the player");
            pixels
        });
        assert_ne!(base, variant, "07 parts must be visually distinct from 00");
        assert_ne!(base, no_hair, "removing hair must be visible");

        let stdout = assert_success(runner(&env, &store, &root, &out).output().unwrap());
        assert!(stdout.contains("3 pass, 0 fail, 0 skip"), "{stdout}");
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        for entry in report["captures"].as_array().unwrap() {
            assert_eq!(entry["status"], "pass", "{entry}");
            assert_eq!(
                entry["image"]["mean_absolute_difference"],
                serde_json::json!([0.0, 0.0, 0.0, 0.0]),
                "{entry}"
            );
        }
    });
}

// T-REF-01 / REF-013 / ITM-072 / ITM-075. Compare to a descriptor with the same
// body part and hand attachment authored directly.
#[test]
fn t_ref_01_runner_matches_equipped_player() {
    gpu_test("t_ref_01_runner_matches_equipped_player", || {
        let env = TestEnv::new().unwrap();
        let folder = env.root.path().join("source");
        let mut assets = generate_looks_fixture(&folder);
        let player_path = folder.join(SYNTHETIC_PLAYER);
        let mut player = descriptor::parse(&fs::read(&player_path).unwrap()).unwrap();
        let mut hand = player.plugs.remove("right_hand").unwrap();
        fs::write(player_path, player.to_toml()).unwrap();

        let part = "looks/parts/hair07.part.glb";
        for (table, row) in [
            (
                "equipment_slots",
                "[[row]]\nid = 3\nkey = 'head'\nrole = 'body'\npart_slot = 'hair'",
            ),
            (
                "items",
                "[[row]]\nid = 3001\nname = 'item.cap'\ncategory = 'armour'\nmodel = 4\nslots = [3]",
            ),
            (
                "item_looks",
                &format!("[[row]]\nid = 4\nmodel = 4\npart = {part:?}"),
            ),
        ] {
            let path = folder.join(format!("tables/{table}.toml"));
            let old = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{old}\n{row}\n")).unwrap();
        }

        let profile = folder.join("profile/looks.toml");
        let looks = fs::read_to_string(&profile)
            .unwrap()
            .replace("right_hand", "right");
        fs::write(profile, looks).unwrap();
        let reference = "looks/equipped.cschr";
        player.parts.insert("hair".into(), part.into());
        hand.joint = Some(cs_formats::character::plug::JointRef::Index(7));
        player.plugs.insert("right".into(), hand);
        fs::write(folder.join(reference), player.to_toml()).unwrap();
        assets.push(reference.into());

        let store = pack_synthetic_assets(env.root.path(), assets.iter().map(String::as_str));
        let suite = env.root.path().join("captures");
        let id = "viewer/equipped";
        let equipped = format!(
            "{}\nequipment = [{{ slot = 0, item = 1001 }}, {{ slot = 3, item = 3001 }}]\nhair = 0",
            bind_actor(SYNTHETIC_PLAYER)
        );
        let manifest = shot_manifest(id, &equipped).replace("equipment = []\n", "");
        let capture = capture_folder(&suite, id, &manifest);
        let reference_manifest = env.root.path().join("reference.toml");
        fs::write(&reference_manifest, shot_manifest(id, &bind_actor(reference))).unwrap();
        let expected = capture.join("expected.png");
        reproduce(&env, &store, &reference_manifest, &expected, &PROFILE_OVERRIDES);
        let undressed = env.root.path().join("undressed.png");
        fs::write(
            &reference_manifest,
            shot_manifest(id, &bind_actor(SYNTHETIC_PLAYER)),
        )
        .unwrap();
        reproduce(&env, &store, &reference_manifest, &undressed, &PROFILE_OVERRIDES);
        assert_ne!(read_png(&undressed).rgba, read_png(&expected).rgba);

        let out = env.root.path().join("report");
        let stdout = assert_success(runner(&env, &store, &suite, &out).output().unwrap());
        assert!(stdout.contains("1 pass, 0 fail, 0 skip"), "{stdout}");
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(
            report_capture(&report, id)["image"]["mean_absolute_difference"],
            serde_json::json!([0.0, 0.0, 0.0, 0.0]),
        );
    });
}

// T-FXR-08, T-FXR-09. Draw each equipped effect independently, then check that
// switching weapon effects off reproduces the exact image of the equipped actor.
#[test]
fn t_ref_01_equipped_effects_obey_weapon_setting() {
    gpu_test("t_ref_01_equipped_effects_obey_weapon_setting", || {
        let env = TestEnv::new().unwrap();
        let root = env.root.path();
        let folder = root.join("source");
        let mut assets = generate_looks_fixture(&folder);
        let effects = root.join("effects");
        cs_testdata::generate_with_capture_assets(&effects).unwrap();
        fs::create_dir_all(folder.join("fx")).unwrap();
        for (id, contents) in [
            (
                "fx/blade.csglow",
                "effect = 'fx/boards.cseffect'\njitter_steps = 1\n",
            ),
            (
                "fx/socket.csfxplug",
                "[[entry]]\neffect = 'fx/boards.cseffect'\njoint = 0\noffset = [0.0, 0.75, 0.0]\n",
            ),
        ] {
            fs::write(folder.join(id), contents).unwrap();
            assets.push(id.into());
        }
        let boards = "fx/boards.cseffect";
        fs::copy(effects.join(boards), folder.join(boards)).unwrap();
        assets.push(boards.into());
        let effects_table = folder.join("tables/effects.toml");
        let existing = fs::read_to_string(&effects_table).unwrap();
        fs::write(
            effects_table,
            format!("{existing}\n[[row]]\nid = 2\neffect = 'fx/blade.csglow'\n"),
        )
        .unwrap();
        let item_table = folder.join("tables/items.toml");
        let items = fs::read_to_string(&item_table).unwrap();
        let sword = items.split("[[row]]").nth(1).unwrap();
        let glow = sword.replace("id = 1001", "id = 1002");
        let plug = sword.replace("id = 1001", "id = 1003");
        fs::write(
            item_table,
            format!(
                r#"{items}
[[row]]{glow}
glow_effect = 2

[[row]]{plug}
effect_plug = "fx/socket.csfxplug"
effect_plug_gated = true
"#
            ),
        )
        .unwrap();

        let store = pack_synthetic_assets(root, assets.iter().map(String::as_str));
        let suite = root.join("captures");
        let reference_manifest = root.join("reference.toml");
        let actor = |item| {
            format!(
                "{}\nequipment = [{{ slot = 0, item = {item} }}]",
                bind_actor(SYNTHETIC_PLAYER)
            )
        };
        let manifest = |id, item| shot_manifest(id, &actor(item)).replace("equipment = []\n", "");
        fs::write(&reference_manifest, manifest("viewer/base", 1001)).unwrap();
        let expected = root.join("expected.png");
        reproduce(&env, &store, &reference_manifest, &expected, &PROFILE_OVERRIDES);

        for (id, item, enabled) in [
            ("viewer/hidden-glow", 1002, false),
            ("viewer/hidden-plug", 1003, false),
            ("viewer/visible-glow", 1002, true),
            ("viewer/visible-plug", 1003, true),
        ] {
            let manifest = manifest(id, item)
                .replace("kind = \"screenshot\"", "kind = \"sequence\"")
                .replace(
                    "\"effects.weapon_effects\" = false",
                    &format!("\"effects.weapon_effects\" = {enabled}"),
                );
            let manifest = format!(
                r#"{manifest}
[sequence]
rate = 30
start = 0.1
count = 1
files = "frame-%02d.png"
"#
            );
            let capture = capture_folder(&suite, id, &manifest);
            fs::copy(&expected, capture.join("frame-00.png")).unwrap();
        }
        let out = root.join("report");
        let output = runner(&env, &store, &suite, &out).output().unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["captures"].as_array().unwrap().len(), 4, "{report}");
        assert!(!output.status.success(), "{report}");
        for kind in ["glow", "plug"] {
            let hidden = report_capture(&report, &format!("viewer/hidden-{kind}"));
            assert_eq!(hidden["status"], "pass", "{hidden}");
            let visible = report_capture(&report, &format!("viewer/visible-{kind}"));
            assert_eq!(visible["status"], "fail", "{visible}");
            assert_eq!(visible["frames"][0]["status"], "fail", "{visible}");
        }
    });
}

// T-REF-01 / REF-021. A missing resolved part is reported before the scene needs a GPU.
#[test]
fn t_ref_01_runner_skips_missing_dressed_part() {
    let env = TestEnv::new().unwrap();
    let assets = generate_looks_fixture(&env.root.path().join("source"));
    let store = pack_synthetic_assets(env.root.path(), assets.iter().map(String::as_str));
    let root = env.root.path().join("captures");
    let out = env.root.path().join("report");
    let id = "viewer/missing-hair";
    capture_folder(
        &root,
        id,
        &shot_manifest(
            id,
            &format!("{}\nface = 0\nhair = 8", bind_actor(SYNTHETIC_PLAYER)),
        ),
    );
    let stdout = assert_success(runner(&env, &store, &root, &out).output().unwrap());
    assert!(stdout.contains("0 pass, 0 fail, 1 skip"), "{stdout}");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
    let entry = &report["captures"][0];
    assert_eq!(entry["id"], id);
    assert_eq!(entry["status"], "skipped");
    assert_eq!(
        entry["reason"],
        "prerequisite missing: looks/parts/hair08.part.glb"
    );
}

// CHR-023 / ITM-055 (spec#19 default). Compare against the same parts in profile-listed slots.
#[test]
fn unlisted_part_slots_render_in_batch_and_capture() {
    gpu_test("unlisted_part_slots_render_in_batch_and_capture", || {
        const LISTED: &str = "characters/hero/hero.cschr";
        const UNLISTED: &str = "characters/hero/unlisted.cschr";

        let env = TestEnv::new().unwrap();
        let folder = env.root.path().join("source");
        let inventory = cs_testdata::generate(&folder).unwrap();
        let mut character = descriptor::parse(&fs::read(folder.join(LISTED)).unwrap()).unwrap();
        character.parts.remove("head").unwrap();
        character.plugs.clear();
        character.collision = None;
        fs::write(folder.join(LISTED), character.to_toml()).unwrap();
        for (listed, unlisted) in [("lower", "part_00"), ("upper", "part_01")] {
            let part = character.parts.remove(listed).unwrap();
            character.parts.insert(unlisted.into(), part);
        }
        fs::write(folder.join(UNLISTED), character.to_toml()).unwrap();
        let assets = inventory.assets.iter().map(String::as_str).chain([UNLISTED]);
        let store = pack_synthetic_assets(env.root.path(), assets);

        let batch = env.root.path().join("batch");
        assert_success(
            env.cli_command()
                .arg(&store)
                .args(["--unsigned", "--render-all", "--out-dir"])
                .arg(&batch)
                .args(["--set", "window.width=160", "--set", "window.height=120"])
                .output()
                .unwrap(),
        );
        let [listed, unlisted] =
            [LISTED, UNLISTED].map(|asset| read_png(&batch.join(asset).join("clip-0000-start.png")).rgba);
        assert_eq!(unlisted, listed, "batch should draw both unlisted parts");

        let manifest = env.root.path().join("capture.toml");
        let image = env.root.path().join("capture.png");
        let [listed, unlisted] = [LISTED, UNLISTED].map(|asset| {
            fs::write(&manifest, shot_manifest("viewer/slots", &bind_actor(asset))).unwrap();
            reproduce(&env, &store, &manifest, &image, &PROFILE_OVERRIDES);
            read_png(&image).rgba
        });
        assert_eq!(unlisted, listed, "capture should draw both unlisted parts");
    });
}

fn image_recordings(env: &TestEnv, store: &Path, folder: &Path, clip: u32, samples: &[(&str, u32, f64)]) {
    let manifest = env.root.path().join("reference-shot.toml");
    for &(file, frame, time) in samples {
        fs::write(
            &manifest,
            shot_manifest("synthetic/reference", &actor(clip, frame, Some(time), false)),
        )
        .unwrap();
        reproduce(env, store, &manifest, &folder.join(file), &PROFILE_OVERRIDES);
    }
}

// T-REF-01 / T-ANI-06 runner half. The frame and event schedules are independent of the capture runner.
#[test]
fn t_ref_01_runner_matches_synthetic_screenshots_sequences_and_timing() {
    gpu_test(
        "t_ref_01_runner_matches_synthetic_screenshots_sequences_and_timing",
        || {
            let env = TestEnv::new().unwrap();
            let (store, _) = build_synthetic_package(env.root.path());
            let root = env.root.path().join("captures");
            let out = env.root.path().join("report");
            let shape_object = "asset = \"meshes/shape_banner.glb\"\nframe = 15";
            for (name, object) in [
                ("mesh", "asset = \"meshes/attrs_pos_only.glb\"".to_owned()),
                ("shape", shape_object.to_owned()),
                ("character", actor(2, 81, None, false)),
            ] {
                let folder = capture_folder(
                    &root,
                    &format!("viewer/{name}"),
                    &shot_manifest(&format!("viewer/{name}"), &object),
                );
                let file = folder.join("capture.toml");
                let expected = folder.join("expected.png");
                reproduce(&env, &store, &file, &expected, &PROFILE_OVERRIDES);
                let image = read_png(&expected);
                assert_eq!((image.width, image.height), (160, 120));
                if name == "shape" {
                    let alternate = env.root.path().join("alternate.png");
                    reproduce(&env, &store, &file, &alternate, &PROFILE_OVERRIDES[..4]);
                    assert_ne!(
                        read_png(&alternate).rgba,
                        image.rgba,
                        "pixel offset must change the rendering"
                    );
                    let zero = env.root.path().join("shape-zero.toml");
                    fs::write(
                        &zero,
                        shot_manifest("synthetic/shape-zero", &shape_object.replace("15", "0")),
                    )
                    .unwrap();
                    reproduce(&env, &store, &zero, &alternate, &PROFILE_OVERRIDES);
                    assert_ne!(
                        read_png(&alternate).rgba,
                        image.rgba,
                        "the shape's key-track frame must change the rendering"
                    );
                }
            }

            // Walk starts at frame 57. Ticks 1, 3, 5, 7 reach 58, 60, 32, 34 through the wrap.
            let fixed = capture_folder(
                &root,
                "anim/fixed",
                &format!(
                    r#"
id = "anim/fixed"
kind = "sequence"
{EXACT_TOLERANCE}
{CAPTURE_VIEW}
[[scene.objects]]
{}
[sequence]
rate = 15
start = 0.03333333333333333
count = 4
files = "frame-%02d.png"
"#,
                    actor(1, 57, None, false)
                ),
            );
            image_recordings(
                &env,
                &store,
                &fixed,
                1,
                &[
                    ("frame-00.png", 58, 1.0 / 30.0),
                    ("frame-01.png", 60, 3.0 / 30.0),
                    ("frame-02.png", 32, 5.0 / 30.0),
                    ("frame-03.png", 34, 7.0 / 30.0),
                ],
            );

            // Attack at 88 reaches 90 on tick 2, pauses on tick 3, blends on ticks 4–6,
            // then advances again on tick 7. A recording between ticks holds the previous pose.
            let uneven = capture_folder(
                &root,
                "anim/uneven",
                &format!(
                    r#"
id = "anim/uneven"
kind = "sequence"
{EXACT_TOLERANCE}
{CAPTURE_VIEW}
[[scene.objects]]
{}
[[mask]]
rect = [2, 0, 1, 1]
reason = "synthetic global mask"
[[frames]]
file = "start.png"
t = 0.0
[[frames]]
file = "between.png"
t = 0.05
mask = [[0, 0, 2, 1]]
[[frames]]
file = "after.png"
t = 0.267
"#,
                    actor(2, 88, None, false)
                ),
            );
            image_recordings(
                &env,
                &store,
                &uneven,
                2,
                &[
                    ("start.png", 88, 0.0),
                    ("between.png", 89, 0.05),
                    ("after.png", 62, 0.267),
                ],
            );
            // Change only the masked pixels in the uneven frame.
            let masked = uneven.join("between.png");
            let mut masked_pixels = read_png(&masked);
            masked_pixels.rgba[..12].fill(255);
            write_test_png(&masked, &masked_pixels);

            let once_sequence = capture_folder(
                &root,
                "anim/once-sequence",
                &format!(
                    r#"
id = "anim/once-sequence"
kind = "sequence"
{EXACT_TOLERANCE}
{CAPTURE_VIEW}
[[scene.objects]]
{}
[[frames]]
file = "last.png"
t = 0.1
[[frames]]
file = "held.png"
t = 0.4
"#,
                    actor(2, 87, None, true)
                ),
            );
            image_recordings(
                &env,
                &store,
                &once_sequence,
                2,
                &[("last.png", 90, 0.1), ("held.png", 90, 0.4)],
            );

            let timing_cases: [(_, _, _, _, &[(_, _, _, _)]); 3] = [
                // Walk reaches 38 and 53 after 4 and 19 ticks. It wraps to 31 on tick 27.
                (
                    "wrap",
                    1,
                    34,
                    false,
                    &[
                        (4, "sound_mark_0", 37, 38),
                        (19, "sound_mark_1", 52, 53),
                        (34, "sound_mark_0", 37, 38),
                        (49, "sound_mark_1", 52, 53),
                    ],
                ),
                // Attack reaches 74 and 80 after 4 and 10 ticks. It pauses on tick 21,
                // blends for three ticks, then reaches 61 on tick 25.
                (
                    "pause-blend",
                    2,
                    70,
                    false,
                    &[
                        (4, "strike_mark_0", 73, 74),
                        (10, "strike_mark_1", 79, 80),
                        (38, "strike_mark_0", 73, 74),
                        (44, "strike_mark_1", 79, 80),
                    ],
                ),
                (
                    "once",
                    2,
                    70,
                    true,
                    &[(4, "strike_mark_0", 73, 74), (10, "strike_mark_1", 79, 80)],
                ),
            ];
            for (name, clip, frame, once, rows) in timing_cases {
                // Observe past a possible second strike for once-and-hold, and separately assert exact times below.
                let tolerance = if once { 1.2 } else { 0.00001 };
                let folder = capture_folder(
                    &root,
                    &format!("anim/{name}"),
                    &format!(
                        r#"
id = "anim/{name}"
kind = "timing"
[[scene.objects]]
{}
[timing]
start = "at the stated initial timeline frame"
columns = ["t", "event", "frame_before", "frame_after"]
file = "events.csv"
tolerance = {tolerance}
"#,
                        actor(clip, frame, None, once)
                    ),
                );
                let mut csv = "t,event,frame_before,frame_after\n".to_owned();
                for &(tick, marker, before, after) in rows {
                    csv.push_str(&format!(
                        "{:.15},{marker},{before},{after}\n",
                        f64::from(tick) / 30.0
                    ));
                }
                fs::write(folder.join("events.csv"), csv).unwrap();
            }

            capture_folder(
                &root,
                "skips/missing",
                &shot_manifest("skip/missing", "asset = \"meshes/missing.glb\""),
            );
            capture_folder(
                &root,
                "skips/looks",
                &shot_manifest(
                    "skip/looks",
                    &format!("{}\nface = 0\nhair = 0", actor(2, 81, None, false)),
                ),
            );
            capture_folder(
                &root,
                "skips/effects",
                &shot_manifest("skip/effects", "asset = \"fx/absent.cseffect\"\ntrigger = 0.0"),
            );
            let stdout = assert_success(runner(&env, &store, &root, &out).output().unwrap());
            assert!(stdout.contains("9 pass, 0 fail, 3 skip"), "{stdout}");
            let report: serde_json::Value =
                serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
            for entry in report["captures"].as_array().unwrap() {
                if let Some(image) = entry["image"].as_object() {
                    assert_eq!(image["share_within_8"], 1.0);
                    assert_eq!(
                        image["mean_absolute_difference"],
                        serde_json::json!([0.0, 0.0, 0.0, 0.0])
                    );
                    assert_eq!(
                        entry["ignored_settings"],
                        serde_json::json!(["audio.volume_master"])
                    );
                }
                if let Some(timing) = entry["timing"].as_object() {
                    assert!(timing["max_time_error"].as_f64().unwrap() < 1e-12, "{timing:?}");
                    let observed = timing["observed"].as_array().unwrap();
                    for expected in timing["expected"].as_array().unwrap() {
                        assert!(
                            observed.iter().any(|row| {
                                row["event"] == expected["event"]
                                    && row["frame_before"] == expected["frame_before"]
                                    && row["frame_after"] == expected["frame_after"]
                                    && (row["t"].as_f64().unwrap() - expected["t"].as_f64().unwrap()).abs()
                                        < 1e-12
                            }),
                            "{expected:?}"
                        );
                    }
                }
                if entry["id"] == "anim/uneven" {
                    assert_eq!(entry["frames"][1]["metrics"]["pixels"], 160 * 120 - 3);
                }
            }
            let md = fs::read_to_string(out.join("report.md")).unwrap();
            for reason in [
                "prerequisite missing",
                // No looks table in this package: face and hair dressing cannot run (ITM-073).
                "prerequisite missing: tables/looks.cstbl",
                "prerequisite missing: fx/absent.cseffect",
            ] {
                assert!(md.contains(reason), "{md}");
            }
            assert!(md.contains("unknown field future"));

            // TST-011 emits all three artifacts and the prefix limits the run to one capture.
            capture_folder(&root, "malformed", "id = 'other/bad'\nkind = 'unsupported'\n");
            let mismatch = root.join("viewer/mesh/expected.png");
            let mut image = read_png(&mismatch);
            image.rgba.fill(255);
            write_test_png(&mismatch, &image);
            let fail = runner(&env, &store, &root, &out)
                .args(["--filter", "viewer/mesh"])
                .output()
                .unwrap();
            assert!(!fail.status.success());
            assert!(String::from_utf8_lossy(&fail.stdout).contains("0 pass, 1 fail, 0 skip"));
            let report: serde_json::Value =
                serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
            let artifacts = out.join(report["captures"][0]["frames"][0]["artifacts"].as_str().unwrap());
            for file in ["expected.png", "actual.png", "difference.png"] {
                assert!(artifacts.join(file).is_file());
            }
        },
    );
}

fn write_test_png(path: &Path, image: &cs_render::RgbaImage) {
    let mut png = png::Encoder::new(fs::File::create(path).unwrap(), image.width, image.height);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let mut png = png.write_header().unwrap();
    png.write_image_data(&image.rgba).unwrap();
    png.finish().unwrap();
}

fn build_capture_package(root: &Path) -> PathBuf {
    let inventory = cs_testdata::generate_with_capture_assets(root.join("source")).unwrap();
    pack_synthetic_assets(root, inventory.assets.iter().map(String::as_str))
}

fn report_capture<'a>(report: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    report["captures"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap()
}

// AUF-010 and spec#38. Both character and effect captures can expect a silent row by ID.
#[test]
fn auf_010_sound_captures_accept_silent_rows() {
    let env = TestEnv::new().unwrap();
    let root = env.root.path();
    let source = root.join("source");
    let inventory = cs_testdata::generate_with_capture_assets(&source).unwrap();
    let sounds = source.join("tables/sound.toml");
    let rows = fs::read_to_string(&sounds).unwrap();
    fs::write(
        &sounds,
        rows.replace("id = 11\nasset = \"snd/capture-tone.flac\"\n", "id = 11\n"),
    )
    .unwrap();
    let store = pack_synthetic_assets(root, inventory.assets.iter().map(String::as_str));
    let suite = root.join("captures");
    cs_testdata::generate_capture_recordings(&suite).unwrap();
    let out = root.join("report");
    let stdout = assert_success(
        runner(&env, &store, &suite, &out)
            .args(["--filter", "sound/"])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("5 pass, 0 fail, 0 skip"), "{stdout}");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
    let walk = &report_capture(&report, "sound/walk")["timing"];
    assert_eq!(walk["expected_markers"], 0);
    assert!(walk["observed"].as_array().unwrap().is_empty());
    let effects = &report_capture(&report, "sound/effect-trigger")["timing"]["observed"];
    assert!(effects[0]["sound"].is_null());
    assert!(effects[0]["sound_file"].is_null());
}

// T-REF-01 and the synthetic portion of T-FXR-13 (REF-010/013/014).
#[test]
fn t_ref_01_effect_sequences_apply_masks_and_omit_particle_draws() {
    gpu_test(
        "t_ref_01_effect_sequences_apply_masks_and_omit_particle_draws",
        || {
            let env = TestEnv::new().unwrap();
            let store = build_capture_package(env.root.path());
            let suite = env.root.path().join("captures");
            cs_testdata::generate_capture_recordings(&suite).unwrap();
            let out = env.root.path().join("report");

            // The delayed bundle is ready on the trigger tick and first renders one tick later.
            let expected = env.root.path().join("expected.toml");
            let fixed = suite.join("fx/fixed");
            let uneven = suite.join("fx/uneven");
            let fixed_manifest = fs::read_to_string(fixed.join("capture.toml"))
                .unwrap()
                .replace("trigger = 0.033333333333333", "trigger = 0.05")
                .replace("rate = 30", "rate = 20\nstep = 0.05");
            let uneven_manifest = fs::read_to_string(uneven.join("capture.toml")).unwrap();
            let scene = |manifest: &str| {
                manifest
                    .lines()
                    .skip_while(|line| *line != "[camera]")
                    .take_while(|line| *line != "[[scene.objects]]")
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            fs::write(&expected, scene(&fixed_manifest)).unwrap();
            reproduce(
                &env,
                &store,
                &expected,
                &fixed.join("frame-00.png"),
                &PROFILE_OVERRIDES,
            );
            fs::copy(fixed.join("frame-00.png"), fixed.join("frame-01.png")).unwrap();
            fs::copy(fixed.join("frame-00.png"), uneven.join("last.png")).unwrap();
            fs::write(
                fixed.join("capture.toml"),
                fixed_manifest
                    .replace(
                        "[camera]",
                        "[[mask]]\nrect = [0, 0, 1, 1]\nreason = 'overlap'\n[camera]",
                    )
                    .replace("count = 2", "count = 3")
                    + "\n[[frames]]\nfile = 'frame-02.png'\nmask = [[0, 0, 2, 1]]\n",
            )
            .unwrap();

            // Seed the active frame from a separate sequence with trigger zero. A clear-colour
            // reference produces both a failure artifact and a check that effects are visible.
            let sample = fixed_manifest
                .replace("trigger = 0.05", "trigger = 0")
                .replace("start = 0", "start = 0.05")
                .replace("count = 2", "count = 1");
            let active_frame = |name: &str, manifest: &str| {
                let root = env.root.path().join(name);
                let folder = capture_folder(&root, "fx", manifest);
                fs::copy(fixed.join("frame-00.png"), folder.join("frame-00.png")).unwrap();
                let output = root.join("report");
                let run = runner(&env, &store, &root, &output).output().unwrap();
                assert!(!run.status.success());
                let report: serde_json::Value =
                    serde_json::from_slice(&fs::read(output.join("report.json")).unwrap()).unwrap();
                let frame = &report_capture(&report, "fx/boards")["frames"][0];
                assert_eq!(frame["status"], "fail");
                output
                    .join(frame["artifacts"].as_str().unwrap())
                    .join("actual.png")
            };
            let rendered = active_frame("active", &sample);
            let mut masked = read_png(&rendered);
            masked.rgba[4] ^= 255;
            write_test_png(&fixed.join("frame-02.png"), &masked);
            let turned = active_frame("heading-zero", &sample.replace("1.570796326794897", "0.0"));
            assert_ne!(
                read_png(&rendered).rgba,
                read_png(&turned).rgba,
                "heading must turn the asset's forward axis"
            );

            let particle_object = uneven_manifest
                .split("[[scene.objects]]")
                .nth(1)
                .unwrap()
                .split("[[frames]]")
                .next()
                .unwrap();
            fs::write(
                &expected,
                format!("{}\n[[scene.objects]]{particle_object}", scene(&uneven_manifest)),
            )
            .unwrap();
            reproduce(
                &env,
                &store,
                &expected,
                &uneven.join("first.png"),
                &PROFILE_OVERRIDES,
            );
            // The billboard is outside this camera. The emitted particles change the second frame.
            fs::copy(uneven.join("first.png"), uneven.join("particle.png")).unwrap();
            let unmasked = out.join("unmasked");
            let run = runner(&env, &store, &suite, &unmasked)
                .args(["--filter", "fx/particles"])
                .output()
                .unwrap();
            assert!(!run.status.success());
            let report: serde_json::Value =
                serde_json::from_slice(&fs::read(unmasked.join("report.json")).unwrap()).unwrap();
            assert_eq!(
                report_capture(&report, "fx/particles")["frames"][1]["status"],
                "fail"
            );

            fs::write(
                uneven.join("capture.toml"),
                format!("omit = ['effect_particles']\n{uneven_manifest}"),
            )
            .unwrap();
            for n in 0..2 {
                let output = out.join(n.to_string());
                let stdout = assert_success(
                    runner(&env, &store, &suite, &output)
                        .args(["--filter", "fx/"])
                        .output()
                        .unwrap(),
                );
                assert!(stdout.contains("2 pass, 0 fail, 0 skip"), "{stdout}");
            }
            let json = |n: usize| fs::read(out.join(n.to_string()).join("report.json")).unwrap();
            assert_eq!(json(0), json(1));
            let report: serde_json::Value = serde_json::from_slice(&json(0)).unwrap();
            let boards = report_capture(&report, "fx/boards");
            assert_eq!(boards["frames"][1]["masked_pixels"], 1);
            assert_eq!(boards["frames"][2]["masked_pixels"], 2);
            assert_eq!(boards["image"]["masked_pixels"], 4);
            let particles = report_capture(&report, "fx/particles");
            assert_eq!(particles["frames"][1]["status"], "pass");
            assert_eq!(particles["frames"][1]["masked_pixels"], 0);
            assert!(
                fs::read_to_string(out.join("0/report.md"))
                    .unwrap()
                    .contains("frame-02.png at 0.100000s had 2 masked pixels")
            );
        },
    );
}

// REF-012, REF-013 and AUD-030, AUD-031, AUD-040. Run without GPU or audio output.
#[test]
fn sound_timing_exit_check() {
    let env = TestEnv::new().unwrap();
    let store = build_capture_package(env.root.path());
    let suite = env.root.path().join("captures");
    cs_testdata::generate_capture_recordings(&suite).unwrap();
    let out = env.root.path().join("report");
    let report =
        || serde_json::from_slice::<serde_json::Value>(&fs::read(out.join("report.json")).unwrap()).unwrap();

    for root in [&suite, &suite.join("sound")] {
        let stdout = assert_success(
            runner(&env, &store, root, &out)
                .args([
                    "--filter",
                    "sound/",
                    "--profile-set",
                    "audio.min_distance=2",
                    "--profile-set",
                    "audio.rolloff=2",
                    "--profile-set",
                    "audio.max_distance=7",
                ])
                .output()
                .unwrap(),
        );
        assert!(stdout.contains("5 pass, 0 fail, 0 skip"), "{stdout}");
        let report = report();
        let death = &report_capture(&report, "sound/death")["timing"]["observed"];
        assert_eq!(death.as_array().unwrap().len(), 1);
        assert!(matches!(death[0]["sound_id"].as_u64(), Some(14 | 15)));
        assert!((death[0]["t"].as_f64().unwrap() - 0.2).abs() < 1e-9);
        let effects = report_capture(&report, "sound/effect-trigger")["timing"]["observed"]
            .as_array()
            .unwrap();
        assert_eq!(effects.len(), 4);
        assert_eq!(effects[0]["sound"]["sound_id"], 11);
        assert_eq!(
            effects[0]["sound"]["position"],
            serde_json::json!([3.0, 0.0, 4.0])
        );
        assert_eq!(effects[0]["sound"]["gain"], 0.25);
        assert!((effects[0]["sound"]["pan"].as_f64().unwrap() + 0.6).abs() < 1e-6);
        assert!(effects[1..].iter().all(|event| event["sound"].is_null()));
    }

    let csv = suite.join("sound/walk/events.csv");
    let original = fs::read_to_string(&csv).unwrap();
    let manifest = suite.join("sound/walk/capture.toml");
    let walk = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        walk.replace("action = \"walk\"", "action = \"attack\""),
    )
    .unwrap();
    let output = runner(&env, &store, &suite, &out)
        .args(["--filter", "sound/walk"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let action_report = report();
    let observed = &report_capture(&action_report, "sound/walk")["timing"]["observed"];
    assert_eq!(observed.as_array().unwrap().len(), 2);
    assert!(
        observed
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["sound_id"] == 12)
    );
    fs::write(&manifest, walk).unwrap();

    for (broken, reason) in [
        (original.replace("sound_move,11", "sound_move,99"), "with ID in"),
        (
            original.replace("0.133333333333333", "0.166666666666667"),
            "with ID in",
        ),
        (original.replace("333,0,", "333,1,"), "with ID in"),
        (
            original.lines().take(2).collect::<Vec<_>>().join("\n"),
            "expected 1 sounds, observed 2",
        ),
        (
            original.lines().next().unwrap().to_owned(),
            "expected 0 sounds, observed 1",
        ),
    ] {
        // A wider tolerance makes omitted markers observable.
        let manifest = suite.join("sound/walk/capture.toml");
        let contents = fs::read_to_string(&manifest).unwrap();
        if reason.starts_with("expected ") {
            fs::write(&manifest, contents.replace("0.00001", "0.51")).unwrap();
        }
        fs::write(&csv, broken).unwrap();
        let output = runner(&env, &store, &suite, &out)
            .args(["--filter", "sound/walk"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let report = report();
        let observed = report_capture(&report, "sound/walk")["reason"].as_str().unwrap();
        assert!(observed.contains(reason), "{observed}");
    }

    let manifest = suite.join("sound/effect-trigger/capture.toml");
    let contents = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, contents.replace("= 20", "= 48")).unwrap();
    let output = runner(&env, &store, &suite, &out)
        .args(["--filter", "sound/effect-trigger"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report = report();
    assert!(
        report_capture(&report, "sound/effect-trigger")["reason"]
            .as_str()
            .unwrap()
            .contains("expected silence")
    );
}

fn build_world_package(root: &Path) -> (PathBuf, cs_pack_core::PackageManifest) {
    let folder = root.join("world");
    let store = root.join("store");
    cs_testdata::generate(&folder).unwrap();
    let table = folder.join("tables/zones.toml");
    let rows = fs::read_to_string(&table).unwrap();
    fs::write(
        table,
        format!(
            "{rows}\nview_factor = 0.5\nsun_hour = 16\nclock_lock = 50000\nclock_lock_date = [0, 0, 12]\nweather_lock = 3\n",
        ),
    )
    .unwrap();
    build_world_release(&folder, store)
}

fn build_world_release(folder: &Path, store: PathBuf) -> (PathBuf, cs_pack_core::PackageManifest) {
    assert_success(
        Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["run", "--quiet", "-p", "cs-pack", "--", "build"])
            .arg(folder)
            .arg("--out")
            .arg(&store)
            .output()
            .unwrap(),
    );
    let blobs = BlobStore::new(&store, Limits::default());
    let hash = fs::read_to_string(store.join("packages/test.synthetic/1.0.0.manifest")).unwrap();
    let hash = hash.trim().parse().unwrap();
    let manifest = cs_pack_core::PackageManifest::read(&blobs, hash).unwrap();
    write_release(&store, &manifest, hash).unwrap();

    (store, manifest)
}

// M2 exit test, REN-061 and ZON-091. Exercise the real package build and viewer CLI.
#[test]
fn t_m2_synthetic_world_fly_through() {
    gpu_test("t_m2_synthetic_world_fly_through", || {
        let env = TestEnv::new().unwrap();
        let (store, manifest) = build_world_package(env.root.path());
        let blobs = BlobStore::new(&store, Limits::default());

        let run = |selection, frames| {
            env.cli_command()
                .arg(&store)
                .args(["--unsigned", "--fly-through", selection, "--frames", frames])
                .output()
                .unwrap()
        };
        let stdout = assert_success(run("all", "12"));
        assert!(stdout.contains("ok zone 1 zones/synthetic.cszone: 12 frames, mean"));
        assert!(stdout.contains("p95") && stdout.contains("max"));
        assert!(stdout.contains("1 zone(s) passed, 0 failed (1024×768)"));
        println!("{stdout}");
        let stdout = assert_success(run("2", "2"));
        assert!(stdout.contains("ok zone 2 zones/synthetic.cszone: 2 frames"));

        let unknown = run("65535", "1");
        assert!(!unknown.status.success());
        assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown zone ID 65535"));

        let texture = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == "textures/seq_frame_0.ktx2")
            .unwrap();
        // The zone's flag texture. ENG-056 draws its stand-in, so the frames render, but the run still reports
        // the zone as failed and names the texture in its own line, not only in the log (T-ZON-14).
        fs::remove_file(blobs.blob_path(texture.hash)).unwrap();
        let failed = run("all", "1");
        let stderr = String::from_utf8_lossy(&failed.stderr);
        assert!(!failed.status.success(), "{stderr}");
        assert!(
            stderr.contains(
                "failed zone 1 zones/synthetic.cszone: assets failed to load: textures/seq_frame_0.ktx2\n"
            ),
            "{stderr}"
        );
        assert!(String::from_utf8_lossy(&failed.stdout).contains("0 zone(s) passed, 1 failed"));
    });
}

// T-AUD-05. A town track starts at frame zero, then the camera enters an area
// with a point sound and music. Both CSV output modes must produce identical records.
#[test]
fn t_aud_05_viewer_sound_log_follows_zone_areas() {
    gpu_test("t_aud_05_viewer_sound_log_follows_zone_areas", || {
        let env = TestEnv::new().unwrap();
        let root = env.root.path();
        let folder = root.join("world");
        cs_testdata::generate(&folder).unwrap();
        let zone_path = folder.join("zones/synthetic.zone.toml");
        let mut zone = fs::read_to_string(&zone_path).unwrap();
        zone.push_str(
            r#"
[[sound_sets]]
music = "music/area.flac"
points = [
    { sound = "snd/point.flac", interval = 0.05 },
    { interval = 0.0 }, { interval = 0.0 }, { interval = 0.0 },
]

[[sound_areas]]
min = [0.0, 21.0]
max = [32.0, 32.0]
set = 0
"#,
        );
        fs::write(zone_path, zone).unwrap();
        let zone_table = folder.join("tables/zones.toml");
        let zones = fs::read_to_string(&zone_table).unwrap();
        fs::write(
            zone_table,
            zones.replacen("id = 1\n", "id = 1\nmusic_town = 1\n", 1),
        )
        .unwrap();
        fs::write(
            folder.join("tables/sound.toml"),
            r#"
[[row]]
id = 1
asset = "music/town.flac"
kind = "music"
max_instances = 0

[[row]]
id = 2
asset = "music/area.flac"
kind = "music"
max_instances = 0

[[row]]
id = 3
asset = "snd/point.flac"
kind = "ui"
max_instances = 0

[[row]]
id = 4
kind = "positional"
max_instances = 0
"#,
        )
        .unwrap();
        for id in ["music/town.flac", "music/area.flac", "snd/point.flac"] {
            let path = folder.join(id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                include_bytes!("../../cs-testdata/fixtures/captures/tone.flac"),
            )
            .unwrap();
        }
        let (store, _) = build_world_release(&folder, root.join("store"));
        let command = || {
            let mut command = env.cli_command();
            command
                .arg(&store)
                .args(["--unsigned", "--sound-log", "1", "--frames", "120"]);
            command
        };
        let stdout = assert_success(command().output().unwrap());
        let file = root.join("sounds.csv");
        assert_eq!(
            assert_success(command().arg("--out").arg(&file).output().unwrap()),
            ""
        );
        assert_eq!(fs::read_to_string(file).unwrap(), stdout);
        let mut reader = csv::Reader::from_reader(stdout.as_bytes());
        assert_eq!(
            reader.headers().unwrap().iter().collect::<Vec<_>>(),
            ["t", "sound_id", "voice_kind", "x", "y", "z", "gain", "pan"]
        );
        let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(
            (&records[0][0], &records[0][1], &records[0][2]),
            ("0.0", "1", "stream")
        );
        assert_eq!((&records[1][1], &records[1][2]), ("2", "stream"));
        assert_eq!((&records[2][1], &records[2][2]), ("3", "ui"));
        let area_time: f64 = records[1][0].parse().unwrap();
        let point_time: f64 = records[2][0].parse().unwrap();
        assert!(area_time > 0.0 && (point_time - area_time - 0.05).abs() <= 2.0 / 60.0);
    });
}

// T-REF-01. Compare package-backed world captures through both public headless entry points.
#[test]
fn t_ref_01_runner_matches_synthetic_world() {
    gpu_test("t_ref_01_runner_matches_synthetic_world", || {
        let env = TestEnv::new().unwrap();
        let (store, _) = build_world_package(env.root.path());
        let suite = env.root.path().join("captures");
        let make = |id: &str, row_and_date: &str, settle: &str, settings: &str, far: f32| {
            let folder = suite.join(id);
            fs::create_dir_all(&folder).unwrap();
            let manifest = folder.join("capture.toml");
            let text = format!(
                r#"
id = "world/{id}"
kind = "screenshot"
zone = "zones/synthetic.cszone"
{row_and_date}
{EXACT_TOLERANCE}
[camera]
position = [16.0, 6.0, 24.0]
look_at = [13.0, 1.0, 11.0]
up = [0.1, 1.0, 0.0]
vertical_fov_deg = 48.0
near = 0.1
far = {far:.1}
[viewport]
width = 128
height = 96
{settle}
[settings]
{settings}
"#
            );
            fs::write(&manifest, text).unwrap();
            let expected = folder.join("expected.png");
            assert_success(
                env.cli_command()
                    .arg(&store)
                    .args(["--unsigned", "--capture"])
                    .arg(&manifest)
                    .arg("--out")
                    .arg(&expected)
                    .output()
                    .unwrap(),
            );
            read_png(&expected)
        };
        let base = "time_of_day = 120\nweather = { preset = 1, percent = 0 }";
        let shot = make("default", base, "", "", 80.0);
        assert_eq!((shot.width, shot.height), (128, 96));
        let explicit = make(
            "explicit-default",
            &format!("{base}\nzone_row = 1\ndate = '2026-01-15'"),
            "[settle]\nlead = 120\nframes = 360\nstep = 0.03333333333333333\ntime_scale = 10",
            "",
            80.0,
        );
        assert_eq!(shot.rgba, explicit.rgba);
        let wet =
            "zone_row = 2\ndate = '2031-04-26'\ntime_of_day = 100\nweather = { preset = 2, percent = 100 }";
        let wet_settle = "[settle]\nlead = 25\nframes = 20\nstep = 0.125\ntime_scale = 10";
        let wet_settings = r#"
"video.view_distance" = 60
"video.texture_quality" = "medium"
"video.texture_quality_terrain" = "low"
"video.texture_quality_objects" = "high"
"video.texture_quality_characters" = "same"
"video.unknown_for_test" = true
"#;
        let custom = make("wet-locked", wet, wet_settle, wet_settings, 35.0);
        let without_effects = make(
            "wet-no-object-effects",
            &format!("{wet}\nomit = ['object_effects']"),
            wet_settle,
            wet_settings,
            35.0,
        );
        assert_eq!(custom.rgba, without_effects.rgba);
        let without_particles = make(
            "wet-no-particles",
            &format!("{wet}\nomit = ['object_effects', 'weather_particles']"),
            wet_settle,
            wet_settings,
            35.0,
        );
        assert_ne!(custom.rgba, without_particles.rgba);
        assert_ne!(custom.rgba, shot.rgba);

        let report = env.root.path().join("report");
        assert_success(
            env.cli_command()
                .arg(&store)
                .args(["--unsigned", "--run-captures"])
                .arg(&suite)
                .arg("--report")
                .arg(&report)
                .output()
                .unwrap(),
        );
        assert!(fs::read_to_string(report.join("report.md")).unwrap().contains(
            "Image tolerance requires a matching fraction of 1 within 0/255 per channel and a mean error of at most 0/255 per channel. Synthetic renders must match exactly"
        ));
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["pass"], 5);
        assert_eq!(report["fail"], 0);
        assert_eq!(report["skip"], 0);
        for entry in report["captures"].as_array().unwrap() {
            assert_eq!(
                entry["image"]["mean_absolute_difference"],
                serde_json::json!([0.0, 0.0, 0.0, 0.0])
            );
            assert_eq!(entry["image"]["share_within_tolerance"], 1.0);
            assert_eq!(entry["warnings"], serde_json::json!([]));
            assert_eq!(
                entry["tolerance"],
                serde_json::json!({
                    "channel": 0, "within": 1.0, "mean": 0.0,
                    "reason": "Synthetic renders must match exactly"
                })
            );
            let ignored = if entry["id"].as_str().unwrap().starts_with("world/wet-") {
                serde_json::json!(["video.unknown_for_test"])
            } else {
                serde_json::json!([])
            };
            assert_eq!(entry["ignored_settings"], ignored);
        }
    });
}

// T-REN-05. Check the workload and timing output shape on the synthetic release.
#[test]
fn t_ren_05_synthetic_world_benchmark() {
    gpu_test("t_ren_05_synthetic_world_benchmark", || {
        let env = TestEnv::new().unwrap();
        let (store, _) = build_world_package(env.root.path());
        let benchmark = |extras: &[&str]| {
            assert_success(
                env.cli_command()
                    .arg(&store)
                    .args([
                        "--unsigned",
                        "--bench",
                        "1",
                        "--frames",
                        "3",
                        "--resolution",
                        "192x108",
                    ])
                    .args(extras)
                    .output()
                    .unwrap(),
            )
        };
        let empty = benchmark(&[]);
        assert!(empty.contains("192x108, 0 characters"));
        assert!(empty.contains("crowd: none"));
        assert!(empty.contains("skinned instances per frame: 0–0"));
        assert!(empty.contains("skinning passes per frame: 0–0"));
        let crowd = benchmark(&["--characters", "100", "--character", "characters/hero/hero.cschr"]);
        assert!(crowd.contains("192x108, 100 characters"));
        assert!(crowd.contains("crowd: representative (clips: idle, walk, attack)"));
        assert!(crowd.contains("skinned instances per frame: 100–100"), "{crowd}");
        assert!(crowd.contains("skinning passes per frame: 1–1"), "{crowd}");
        let identical = benchmark(&[
            "--characters",
            "100",
            "--character",
            "characters/hero/hero.cschr",
            "--crowd",
            "identical",
        ]);
        assert!(identical.contains("crowd: identical"));
        assert!(
            identical.contains("skinning passes per frame: 1–1"),
            "{identical}"
        );
        assert!(
            identical.contains("skinned instances per frame: 100–100"),
            "{identical}"
        );
        let gpu = cs_render::GpuDevice::headless().unwrap();
        let features = gpu.device().features();
        let timing_row = |report: &str, pass, clock| {
            report.lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some(pass) && fields.next() == Some(clock)
            })
        };
        for (feature, pass) in [
            (wgpu::Features::TIMESTAMP_QUERY, "Skinning"),
            (wgpu::Features::TIMESTAMP_QUERY, "Total"),
            (wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES, "Terrain"),
        ] {
            assert_eq!(
                timing_row(&crowd, pass, "GPU"),
                features.contains(feature),
                "{crowd}"
            );
        }
        for report in [empty, crowd, identical] {
            assert!(report.contains("3 measured frames"));
            assert!(report.contains("adapter:") && report.contains("provisional"));
            assert!(report.contains("mean ms") && report.contains("p50 ms") && report.contains("p95 ms"));
            assert!(report.contains("p99 ms") && report.contains("max ms"));
            for pass in [
                "Sky",
                "Terrain",
                "Shapes",
                "Characters",
                "Water",
                "Transparent",
                "Effects",
                "Weather",
                "WorldUi",
                "ScreenUi",
                "Classic",
                "SceneCopy",
                "Display",
                "CameraCrowd",
                "WorldPrepare",
                "CharacterLod",
                "Animation",
                "CloakUpdate",
                "SkinPrepare",
                "SkinSubmit",
                "AttachmentPrep",
                "PlugPrep",
                "TrailSample",
                "CloakGeometry",
                "DrawSubmit",
                "ScenePrepare",
                "FrameSubmit",
                "Total",
            ] {
                let stats = report
                    .lines()
                    .find(|line| {
                        let mut fields = line.split_whitespace();
                        fields.next() == Some(pass) && fields.next() == Some("CPU")
                    })
                    .unwrap_or_else(|| panic!("missing timing row for {pass}: {report}"));
                let metrics: Vec<_> = stats
                    .split_whitespace()
                    .skip(2)
                    .map(|value| value.parse::<f64>().unwrap())
                    .collect();
                assert_eq!(metrics.len(), 5);
                assert!(metrics.iter().all(|&value| value.is_finite() && value >= 0.0));
            }
            assert!(
                report
                    .lines()
                    .any(|line| line.starts_with("Total") && line.contains("Wall"))
            );
        }
    });
}

// T-ENT-17 and GST-088. Render both scene entry points using the same synthetic characters.
#[test]
fn t_ent_17_world_and_character_select_shadow_setting() {
    gpu_test("t_ent_17_world_and_character_select_shadow_setting", || {
        use cs_engine::assets::{Assets, RuntimeProfile};
        use cs_engine::front_scene::{SelectShadow, prepare_select};
        use cs_engine::scene::camera::{Camera, CameraMode};
        use cs_engine::scene::{
            CLEAR, Object, Preview, WorldEntry, WorldFrame, WorldScene, zones_for_release,
        };
        use cs_pack_core::SupportedFormats;
        use cs_platform::window::PixelSize;
        use cs_render::{GpuDevice, OffscreenTarget, RenderSettings};
        use glam::{Vec2, Vec3};
        use std::sync::Arc;
        use std::time::Duration;

        const SCENE_ID: &str = "profile/front/scenes/select.toml";
        let temp = TempDir::new().unwrap();
        let folder = temp.path().join("fixture");
        let inventory = cs_testdata::generate(&folder).unwrap();
        fs::create_dir_all(folder.join("profile/front/scenes")).unwrap();
        fs::write(
            folder.join(SCENE_ID),
            r#"
[shadow]
texture_size = 64
lod_offset = 1
quad_size = 3.0
alpha = 0.8

[[slots]]
index = 0
position = [13, 0, 11]
spot_from = [0, 3, 0]
heading = 0
create_heading = 0
[[slots]]
index = 1
position = [17, 0, 11]
spot_from = [0, 3, 0]
heading = 0
create_heading = 0
[[slots]]
index = 2
position = [20, 0, 11]
spot_from = [0, 3, 0]
heading = 0
create_heading = 0
"#,
        )
        .unwrap();
        let mut formats = SupportedFormats::new();
        for kind in inventory.counts.keys() {
            formats.support(kind.parse().unwrap(), 1..=u32::MAX);
        }
        let resolver = Arc::new(cs_pack::load_folder(&folder, None, &Limits::default(), &formats).unwrap());
        let profile = RuntimeProfile::load(
            &resolver,
            &[
                "entities.shadow.scale=1".into(),
                "entities.shadow.elevation=[0.75,0.75]".into(),
                "entities.shadow.lift=0.25".into(),
            ],
        )
        .unwrap();
        let registry = cs_platform::config::Registry::<cs_platform::config::Player>::new(
            cs_render::settings::config_keys(),
        )
        .unwrap();
        let config = registry
            .load_with_env(Default::default(), &Default::default(), &[])
            .unwrap();
        let render = RenderSettings::from_config(&config).unwrap();
        let options = render.render_options(profile.render);
        let size = PixelSize::new(192, 144);
        let gpu = GpuDevice::headless().unwrap();
        let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
        let mut assets = Assets::new(gpu, Arc::clone(&resolver), profile, &render).unwrap();
        let zones = zones_for_release(&resolver, &assets.profile).unwrap().unwrap();
        let id = "characters/hero/hero.cschr".parse().unwrap();
        let mut objects = [13.0, 17.0].map(|x| {
            let mut object = Object::from(Preview::load(&mut assets, &id, AssetKind::Character).unwrap());
            object.placement.position = Vec3::new(x, 0.0, 11.0);
            object
        });
        let mut world = None;
        let mut camera = Camera {
            mode: CameraMode::FreeFly,
            position: Vec3::new(15.0, 5.0, 19.0),
            yaw: std::f32::consts::PI,
            pitch: -0.45,
            ..Camera::default()
        };
        WorldScene::enter(
            &mut world,
            &zones,
            1,
            &mut assets,
            &mut camera,
            WorldEntry {
                options,
                size,
                preserve_camera: true,
                capture: None,
                objects: &objects,
            },
        )
        .unwrap();
        let mut world = world.unwrap();
        for object in &mut objects {
            let p = &mut object.placement.position;
            p.y = world.terrain().height_at(Vec2::new(p.x, p.z)).unwrap();
        }
        let mut render = |enabled, selection: Option<Option<usize>>| {
            let frame = WorldFrame {
                objects: &mut objects,
                fixed: true,
                ..WorldFrame::default()
            };
            let prepared = if let Some(in_view) = selection {
                prepare_select(
                    &mut world,
                    size,
                    &assets,
                    &mut camera,
                    Duration::ZERO,
                    frame,
                    SelectShadow {
                        scene: SCENE_ID,
                        in_view,
                        enabled,
                    },
                )
                .unwrap()
            } else {
                world.set_shadows(enabled);
                world
                    .prepare_with(size, &assets, &mut camera, Duration::ZERO, frame)
                    .unwrap()
            };
            output.render(CLEAR, |pass| prepared.present(pass)).unwrap();
            output.read_back().unwrap().rgba
        };
        let baseline = render(false, None);
        assert_ne!(render(true, None), baseline);
        assert_eq!(render(false, Some(Some(0))), baseline);
        assert_eq!(render(true, Some(None)), baseline);
        let first = render(true, Some(Some(0)));
        let second = render(true, Some(Some(1)));
        let changed = |target: &[u8]| -> Vec<usize> {
            target
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline.as_chunks::<4>().0)
                .enumerate()
                .filter_map(|(pixel, (actual, original))| (actual != original).then_some(pixel))
                .collect()
        };
        let first = changed(&first);
        let second = changed(&second);
        assert!(!first.is_empty() && !second.is_empty());
        assert!(!first.iter().any(|pixel| second.contains(pixel)));
    });
}

#[test] // T-LAY-04, LAY-060, STR-004, STR-026, UIS-060 and GST-012.
fn t_lay_04_preview_uses_release_text_and_reports_missing_ids() {
    gpu_test(
        "t_lay_04_preview_uses_release_text_and_reports_missing_ids",
        || {
            use cs_testdata::front::layout_preview as fixture;

            let env = TestEnv::new().unwrap();
            let store = build_layout_preview_release(&env);
            let out = env.root.path().join("preview");
            let stdout = preview_layouts(&env, &store, &out, &["--viewport", "120x96", "--ui-scale=1"]);
            assert!(stdout.contains(
                "missing control ID: login / layouts/preview.cslayout / panelbinding/missing_button"
            ));
            assert!(stdout.contains("missing control ID: login / layouts/preview.cslayout / news_02"));
            for path in ["panelbinding/ACCOUNT_NAME", "panel_account/password", "news_03"] {
                assert!(!stdout.contains(path), "unexpected missing path {path}: {stdout}");
            }
            assert!(stdout.contains("missing control ID: nation_confirm / layouts/wide.cslayout / text"));
            let image = read_png(&out.join("layouts/preview.cslayout.png"));
            assert_eq!((image.width, image.height), (120, 96));
            let expected = fixture::reference_rgba();
            let mismatch = image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0)
                .enumerate()
                .find(|(_, (actual, expected))| actual != expected);
            assert_eq!(
                mismatch, None,
                "first differing pixel (row-major index, actual, expected)"
            );
            assert!(out.join("layouts/compact.cslayout.png").exists());
            assert!(!out.join("layouts/wide.cslayout.png").exists());

            let unplaced = read_png(&out.join("layouts/preview.cslayout@2.png"));
            assert_eq!(layout_pixel(&unplaced, 10, 12), fixture::RED);
            let anchor = read_png(&out.join("layouts/anchor.cslayout.png"));
            assert_eq!(layout_pixel(&anchor, 99, 82), fixture::RED);
            assert_eq!(layout_pixel(&anchor, 98, 82), [0; 4]);

            let default = env.root.path().join("default");
            preview_layouts(&env, &store, &default, &[]);
            let image = read_png(&default.join("layouts/preview.cslayout.png"));
            assert_eq!((image.width, image.height), (1024, 768));
            assert_eq!(layout_pixel(&image, 461, 346), fixture::RED);
            assert_eq!(layout_pixel(&image, 460, 346), [0; 4]);
        },
    );
}

#[test] // LAY-060, T-LAY-03 (width variant, scale and clipping at viewport edges).
fn t_lay_03_preview_highlights_ids_and_selects_width_variant() {
    gpu_test(
        "t_lay_03_preview_highlights_ids_and_selects_width_variant",
        || {
            use cs_testdata::front::layout_preview as fixture;

            const YELLOW: [u8; 4] = [255, 224, 32, 255];
            let env = TestEnv::new().unwrap();
            let store = build_layout_preview_release(&env);
            let out = env.root.path().join("filtered");
            preview_layouts(
                &env,
                &store,
                &out,
                &[
                    "--viewport=160x125",
                    "--ui-scale",
                    "2",
                    "--highlight-ids=HIDDEN_?O*",
                ],
            );
            let filtered = read_png(&out.join("layouts/preview.cslayout.png"));
            assert_eq!((filtered.width, filtered.height), (160, 125));
            assert_eq!(
                layout_pixel(&filtered, 138, 15),
                YELLOW,
                "hidden control's left edge"
            );
            assert_eq!(
                layout_pixel(&filtered, 100, 5),
                YELLOW,
                "first pixel of the H label"
            );
            assert_eq!(
                layout_pixel(&filtered, 10, 44),
                [0; 4],
                "non-matching button edge"
            );
            assert!(!out.join("layouts/compact.cslayout.png").exists());
            let wide = read_png(&out.join("layouts/wide.cslayout.png"));
            assert_eq!(
                layout_pixel(&wide, 0, 52),
                fixture::RED,
                "oversized variant is clamped"
            );
            assert_eq!(layout_pixel(&wide, 8, 52), [0; 4]);

            let all = env.root.path().join("all");
            preview_layouts(
                &env,
                &store,
                &all,
                &["--viewport", "120x96", "--ui-scale", "1", "--highlight-ids"],
            );
            let image = read_png(&all.join("layouts/preview.cslayout.png"));
            assert_eq!(layout_pixel(&image, 25, 42), YELLOW, "button outline");
            assert_eq!(layout_pixel(&image, 89, 18), YELLOW, "hidden control outline");
        },
    );
}

fn build_layout_preview_release(env: &TestEnv) -> PathBuf {
    let path = env.root.path().join("store");
    let store = BlobStore::new(&path, Limits::default());
    let assets = cs_testdata::front::layout_preview::assets().unwrap();
    let mut builder = PackageBuilder::new(&store, "viewer.layouts".parse().unwrap(), Version::new(1, 0, 0));
    for (id, kind, bytes) in &assets {
        builder
            .add_asset(PackageAsset {
                id: id.parse().unwrap(),
                kind: *kind,
                format: 1,
                role: Role::Client,
                bytes,
                already_compressed: false,
            })
            .unwrap();
    }
    let (manifest, hash) = builder.build().unwrap();
    write_release(&path, &manifest, hash).unwrap();
    path
}

fn preview_layouts(env: &TestEnv, store: &Path, out: &Path, flags: &[&str]) -> String {
    assert_success(
        env.cli_command()
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .arg("--render-layouts")
            .arg(store)
            .arg("--out")
            .arg(out)
            .args(flags)
            .output()
            .unwrap(),
    )
}

fn layout_pixel(image: &cs_render::RgbaImage, x: u32, y: u32) -> [u8; 4] {
    *image
        .rgba
        .as_chunks::<4>()
        .0
        .get((y * image.width + x) as usize)
        .unwrap()
}

// ENG-114 and T-ENG-16. Run the normal offscreen CLI with a shortened protocol.
#[test]
fn t_eng_16_fixed_scene_csv_reports_drawn_characters_by_lod() {
    gpu_test("t_eng_16_fixed_scene_csv_reports_drawn_characters_by_lod", || {
        let env = TestEnv::new().unwrap();
        let content = env.root.path().join("content");
        cs_testdata::generate(&content).unwrap();
        let manifest = env.root.path().join("capture.toml");
        let csv = env.root.path().join("stats.csv");
        let scene = r#"
id = "world/formation"
kind = "screenshot"
zone = "zones/synthetic.cszone"
time_of_day = 120
weather = { preset = 1, percent = 0 }

[[camera_path]]
t = 0.0
position = [16.0, 2.5, 25.0]
look_at = [16.0, 2.0, 15.0]
up = [0.0, 1.0, 0.0]
vertical_fov_deg = 45.0
near = 0.1
far = 80.0

[[camera_path]]
t = 1.0
position = [16.05, 2.5, 25.0]
look_at = [16.0, 2.0, 15.0]
up = [0.0, 1.0, 0.0]
vertical_fov_deg = 45.0
near = 0.1
far = 80.0

[viewport]
width = 128
height = 96

[settle]
frames = 0

[[scene.objects]]
asset = "characters/hero/hero.cschr"
position = [16.0, 1.7, 23.5]
clip = "idle"

[[scene.objects]]
asset = "characters/hero/hero.cschr"
position = [16.5, 1.7, 18.0]
heading = 1.0
clip = "walk"
equipment.plugs.right_hand = false

[[scene.objects]]
asset = "characters/hero/hero.cschr"
position = [16.0, 1.7, 200.0]
clip = "idle"
"#;
        fs::write(&manifest, scene).unwrap();
        let stdout = assert_success(
            env.cli_command()
                .arg("--content")
                .arg(&content)
                .arg("--bench-scene")
                .arg(&manifest)
                .args(["--bench-seconds", "2", "--stats-file"])
                .arg(&csv)
                .output()
                .unwrap(),
        );
        assert!(stdout.contains("0 s warm-up, 2 s measured"), "{stdout}");
        assert!(stdout.contains("wall p99") && stdout.contains("max"), "{stdout}");
        let csv = fs::read_to_string(csv).unwrap();
        let mut lines = csv.lines();
        let header: Vec<_> = lines.next().unwrap().split(',').collect();
        let rows: Vec<_> = lines.map(|row| row.split(',').collect::<Vec<_>>()).collect();
        assert_eq!(rows.len(), 2, "{csv}");
        for (second, values) in rows.iter().enumerate() {
            assert_eq!(values.len(), header.len());
            let value = |name| values[header.iter().position(|column| *column == name).unwrap()];
            let count = |name| value(name).parse::<usize>().unwrap();
            assert_eq!(count("second"), second + 1);
            assert!(count("frame_fps") > 0, "{stdout}\n{csv}");
            assert!(value("frame_p99_ms").parse::<f64>().unwrap() > 0.0);
            let lods = [
                "render_characters_lod0",
                "render_characters_lod1",
                "render_characters_lod2",
                "render_characters_lod3",
            ]
            .map(count);
            assert_eq!(lods.iter().sum::<usize>(), 2, "{csv}");
            assert_eq!(lods.into_iter().filter(|&n| n == 1).count(), 2, "{csv}");
            assert!(count("render_draw_calls") > 2);
            assert!(count("render_triangles") >= count("render_draw_calls"));
            assert_eq!(count("entities_store_size"), 3);
            assert_eq!(count("entities_drawn"), 2);
            assert!(count("assets_texture_ready") > 0);
            count("effects_live_instances");
            count("audio_playing_voices");
            // ENG-121, Q-1653: one pending figure across the texture and mesh caches.
            count("render_upload_pending_bytes");
        }

        let shot = env.root.path().join("scene.png");
        assert_success(
            env.cli_command()
                .arg("--content")
                .arg(&content)
                .arg("--capture")
                .arg(&manifest)
                .arg("--out")
                .arg(&shot)
                .output()
                .unwrap(),
        );
        assert_eq!(read_png(&shot).width, 128);
    });
}

/// The newest SET-073 session log the viewer wrote (`cs-viewer-<yyyymmdd>-<hhmmss>[-n].log`).
fn latest_viewer_log(dir: &Path) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name()?.to_str()?.to_owned();
            cs_platform::log::parse_log_file_name("cs-viewer", &name).map(|key| (key, path))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, path)| path)
        .unwrap_or_else(|| panic!("the viewer wrote no session log in {}", dir.display()))
}
