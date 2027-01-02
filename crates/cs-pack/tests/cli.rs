#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use cs_formats::table::{Table, Value};
use cs_pack_core::{
    AssetEntry, AssetId, AssetKind, BlobHash, BlobStore, Limits, PackageAsset, PackageBuilder,
    PackageManifest, Realm, ReleaseHistory, ReleaseManifest, Role, SupportedFormats, verify_release,
};

#[path = "cli/audio.rs"]
mod audio;
#[path = "cli/companion_tables.rs"]
mod companion_tables;
#[path = "cli/meshes.rs"]
mod meshes;
#[path = "cli/server_data.rs"]
mod server_data;
#[path = "cli/textures.rs"]
mod textures;

const VERSION: &str = "1.0.0";
const BASE: &str = "base@1.0.0";
const OVERLAY: &str = "overlay@1.0.0";
const PROFILE: &str = r#"
name = "synthetic"
version = "1.0.0"
profile_api = "3.0"
[parts]
tables = ["test_items", "test_groups"]
"#;
const GROUP_SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "label"
type = "string"
"#;
const ITEM_SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "group"
type = "ref"
table = "test_groups"

[[column]]
name = "quantity"
type = "u32"
"#;
const ITEMS_TOML: &str = "[[row]]\nid = 42\ngroup = 4\nquantity = 8\n";
const GROUPS_CSV: &str = "id,label\n4,provisions\n2,equipment\n";
const SCRIPT: &str = "return { damage = function(...) return 1 end }\n";
const RAW: &[u8] = b"\x00\x01\xff\n";

fn cmd() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cs-pack"));
    for name in [
        "SOURCE_DATE_EPOCH",
        "CS_PACK_COMPRESSION_LEVEL",
        "CS_PACK_MAX_ASSET_SIZE",
        "CS_PACK_MAX_MANIFEST_SIZE",
        "CS_PACK_MAX_ASSETS_PER_PACKAGE",
        "CS_PACK_MAX_PACKAGES_PER_RELEASE",
    ] {
        command.env_remove(name);
    }
    command
}

fn success(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8(output.stdout).unwrap()
}

fn failed(command: &mut Command, messages: &[&str]) {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().unwrap();
    assert!(
        !status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&stdout)
    );
    let stderr = String::from_utf8(stderr).unwrap();
    for message in messages {
        assert!(
            stderr.contains(message),
            "{command:?}\nexpected {message:?} in {stderr:?}"
        );
    }
}

fn put(root: &Path, id: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join(id);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn descriptor(root: &Path, name: &str, extra: &str) {
    put(
        root,
        "package.toml",
        format!("name = {name:?}\nversion = {VERSION:?}\n{extra}"),
    );
}

fn base(folder: &Path, items: &str) {
    descriptor(
        folder,
        "base",
        r#"
[kinds]
raw = ["tools/**"]
[roles]
server = ["tools/**"]
client = ["tools/base.bin"]
both = ["tools/base.bin"]
"#,
    );
    put(folder, "profile/profile.toml", PROFILE);
    put(folder, "profile/tables/test_items.schema.toml", ITEM_SCHEMA);
    put(folder, "profile/tables/test_groups.schema.toml", GROUP_SCHEMA);
    put(folder, "profile/rules/custom/damage.luau", SCRIPT);
    put(folder, "tables/test_items.toml", items);
    put(folder, "tables/test_groups.csv", GROUPS_CSV);
    put(folder, "tools/base.bin", RAW);
    put(folder, "tools/replace.bin", "original bytes");
    put(folder, "tools/remove.bin", "removed bytes");
}

fn build(folder: &Path, root: &Path) -> Command {
    let mut command = cmd();
    command.arg("build").arg(folder).arg("--out").arg(root);
    command
}

fn compose(root: &Path, number: u64, packages: &[&str]) -> Command {
    let mut command = cmd();
    command
        .arg("release")
        .arg("--out")
        .arg(root)
        .args(["--realm", "synthetic", "--channel", "test", "--number"])
        .arg(number.to_string());
    for package in packages {
        command.args(["--package", package]);
    }
    command
}

fn release(root: &Path) -> PathBuf {
    root.join("channels/test.release")
}

fn signature(root: &Path) -> PathBuf {
    root.join("channels/test.release.sig")
}

fn dated(command: &mut Command) -> &mut Command {
    command.args(["--created", "2026-01-01T05:00:00+05:00"])
}

// Engine #43 playtest acceptance, PKG-090.
#[test]
fn build_and_release_use_plain_progress_on_stderr_and_support_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    let quiet_store = dir.path().join("quiet-store");
    base(&input, ITEMS_TOML);

    let assert_progress = |output: &Output| {
        assert!(output.status.success(), "{:?}", output.stderr);
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert!(stderr.starts_with("cs-pack: reading, assets 0/? ("));
        assert!(stderr.ends_with('\n'));
        assert!(!stderr.contains(['\r', '\x1b']));
    };
    let assert_quiet = |output: &Output, quiet: &Output| {
        assert!(quiet.status.success(), "{:?}", quiet.stderr);
        assert!(quiet.stderr.is_empty());
        assert_eq!(quiet.stdout, output.stdout);
    };
    let output = build(&input, &store).output().unwrap();
    assert_progress(&output);
    assert_quiet(
        &output,
        &build(&input, &quiet_store).arg("--quiet").output().unwrap(),
    );

    let output = dated(&mut compose(&store, 1, &[BASE])).output().unwrap();
    assert_progress(&output);
    assert_quiet(
        &output,
        &dated(&mut compose(&quiet_store, 1, &[BASE]))
            .arg("--quiet")
            .output()
            .unwrap(),
    );
    assert_eq!(snapshot(&store), snapshot(&quiet_store));
}

fn keygen(key: &Path) -> String {
    let output = success(cmd().args(["keygen", "--out"]).arg(key));
    let mut lines = output.lines();
    let id = lines.next().unwrap();
    let entry = lines.next().unwrap();
    assert_eq!(id.len(), 16);
    assert!(entry.contains(id));
    assert_eq!(lines.next(), None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(key).unwrap().permissions().mode() & 0o777, 0o600);
    }
    entry.to_owned()
}

fn realm_file(path: &Path, entry: &str, channel: &str) {
    fs::write(
        path,
        format!(
            r#"
id = "synthetic"
name = "Synthetic test"
content_url = "https://content.example.test"
build_url = "https://build.example.test"
content_keys = [{entry}]
build_keys = []
channel = {channel:?}
[login]
host = "login.example.test"
port = 1234
"#
        ),
    )
    .unwrap();
}

fn sign(release: &Path, key: &Path) -> Command {
    let mut command = cmd();
    command.arg("sign").arg(release).arg("--key").arg(key);
    command
}

fn verify(root: &Path, realm: &Path) -> Command {
    let mut command = cmd();
    command.arg("verify").arg(root).arg("--realm-file").arg(realm);
    command
}

fn extract(root: &Path, realm: &Path, asset: &str, out: &Path) -> Command {
    let mut command = cmd();
    command
        .arg("extract")
        .arg(root)
        .args(["--channel", "test", "--realm-file"])
        .arg(realm)
        .args(["--asset", asset, "--out"])
        .arg(out);
    command
}

fn inspect(root: &Path, selection: [&str; 2]) -> Vec<AssetEntry> {
    let json = success(cmd().arg("inspect").arg(root).args(selection).arg("--json"));
    serde_json::from_str(&json).unwrap()
}

fn blob(root: &Path, hash: BlobHash) -> PathBuf {
    BlobStore::new(root, Limits::default()).blob_path(hash)
}

#[test]
fn ops_010_writes_only_exclusive_server_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("out");
    let base = dir.path().join("base");
    let overlay = dir.path().join("overlay");
    let rules = "[kinds]\nraw = [\"**\"]\n[roles]\nserver = [\"private/**\"]\nclient = [\"client/**\"]\n";
    descriptor(&base, "base", rules);
    put(&base, "private/first.bin", "first secret");
    put(&base, "private/duplicate.bin", "first secret");
    put(&base, "private/second.bin", "second secret");
    put(&base, "client/client-only.bin", "client only");
    put(&base, "both-only.bin", "both only");
    put(&base, "client/shared.bin", "client shared");
    put(&base, "both-shared.bin", "both shared");
    let manifest_hash = success(&mut build(&base, &root)).trim().parse().unwrap();
    let store = BlobStore::new(&root, Limits::default());
    let manifest = PackageManifest::read(&store, manifest_hash).unwrap();

    descriptor(
        &overlay,
        "overlay",
        &format!("overlays = [\"base\"]\nremove = [\"client/shared.bin\"]\n{rules}"),
    );
    put(&overlay, "private/shared-with-client.bin", "client shared");
    put(&overlay, "private/shared-with-both.bin", "both shared");
    put(
        &overlay,
        "private/shared-with-manifest.bin",
        manifest.encode_json(store.limits()).unwrap(),
    );
    success(&mut build(&overlay, &root));
    success(dated(&mut compose(&root, 1, &[BASE, OVERLAY])));

    let mut expected =
        ["first secret", "second secret"].map(|text| BlobHash::digest(text.as_bytes()).to_string());
    expected.sort_unstable();
    let exclusions = root.join("server-only.txt");
    assert_eq!(
        fs::read_to_string(&exclusions).unwrap(),
        expected.join("\n") + "\n"
    );

    fs::remove_dir_all(base.join("private")).unwrap();
    success(&mut build(&base, &root));
    success(dated(&mut compose(&root, 2, &[BASE])));
    assert_eq!(fs::read_to_string(exclusions).unwrap(), "");
}

struct Signed {
    directory: tempfile::TempDir,
    root: PathBuf,
    package: BlobHash,
    realm: PathBuf,
    key: PathBuf,
}

impl Signed {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("store");
        let folder = directory.path().join("input");
        descriptor(&folder, "base", "[kinds]\nraw = [\"**\"]\n");
        put(&folder, "sample.bin", b"A short opaque asset.");
        let package = success(&mut build(&folder, &root)).trim().parse().unwrap();
        let key = directory.path().join("content.pem");
        let realm = directory.path().join("synthetic.csrealm");
        realm_file(&realm, &keygen(&key), "test");
        success(dated(&mut compose(&root, 1, &[BASE])));
        success(&mut sign(&release(&root), &key));
        Self {
            directory,
            root,
            package,
            realm,
            key,
        }
    }

    fn corrupt_checks(&self, message: &str) {
        failed(&mut verify(&self.root, &self.realm), &[message]);
        let output = self.directory.path().join("extracted.bin");
        failed(
            &mut extract(&self.root, &self.realm, "sample.bin", &output),
            &[message],
        );
        assert!(!output.exists());
    }

    fn asset_blob(&self) -> PathBuf {
        let assets = inspect(&self.root, ["--package", BASE]);
        blob(&self.root, assets[0].hash)
    }
}

#[test]
fn t_m0_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let base_folder = dir.path().join("base");
    let overlay_folder = dir.path().join("overlay");
    let store = dir.path().join("store");
    base(&base_folder, ITEMS_TOML);
    descriptor(
        &overlay_folder,
        "overlay",
        r#"
depends = [{ name = "base", requirement = "^1.0" }]
overlays = ["base"]
remove = ["tools/remove.bin"]
[kinds]
raw = ["tools/**"]
"#,
    );
    put(&overlay_folder, "tools/replace.bin", "replacement");
    let key = dir.path().join("content.pem");
    let realm = dir.path().join("synthetic.csrealm");
    // Explicit channel selection overrides the realm's default in verify and extract.
    realm_file(&realm, &keygen(&key), "live");
    let hash = success(&mut build(&base_folder, &store));
    assert_eq!(
        fs::read_to_string(store.join("packages/base/1.0.0.manifest")).unwrap(),
        hash
    );
    success(&mut build(&overlay_folder, &store));
    success(dated(&mut compose(&store, 1, &[BASE, OVERLAY])));
    assert!(!signature(&store).exists());
    success(&mut sign(&release(&store), &key));
    assert_eq!(
        success(verify(&store, &realm).args(["--channel", "test"])),
        "verified 8 assets\n"
    );

    let base_assets = inspect(&store, ["--package", BASE]);
    assert_eq!(base_assets.len(), 9);
    assert!(
        base_assets
            .iter()
            .any(|asset| asset.id.as_str() == "tools/remove.bin")
    );
    let assets = inspect(&store, ["--release", "test"]);
    let expected = [
        "profile/profile.toml",
        "profile/rules/custom/damage.luau",
        "profile/tables/test_groups.schema.toml",
        "profile/tables/test_items.schema.toml",
        "tables/test_groups.cstbl",
        "tables/test_items.cstbl",
        "tools/base.bin",
        "tools/replace.bin",
    ];
    assert_eq!(
        assets.iter().map(|asset| asset.id.as_str()).collect::<Vec<_>>(),
        expected
    );
    let output = dir.path().join("extracted");
    for asset in assets {
        let id = asset.id.as_str();
        success(&mut extract(&store, &realm, id, &output));
        let bytes = fs::read(&output).unwrap();
        assert_eq!(BlobHash::digest(&bytes), asset.hash);
        assert_eq!(bytes.len() as u64, asset.size);
        assert_eq!(
            fs::metadata(blob(&store, asset.hash)).unwrap().len(),
            asset.stored_size
        );
        match id {
            "tables/test_items.cstbl" => {
                assert_eq!(asset.kind, AssetKind::Table);
                let table = Table::from_bytes(&bytes).unwrap();
                assert_eq!(table.len(), 1);
                let item = table.get(42u32).unwrap();
                assert_eq!(item.get("group"), Some(Value::UInt(4)));
                assert_eq!(item.get("quantity"), Some(Value::UInt(8)));
            }
            "tables/test_groups.cstbl" => {
                let table = Table::from_bytes(&bytes).unwrap();
                assert_eq!(table.len(), 2);
                assert_eq!(
                    table.get(2u32).unwrap().get("label"),
                    Some(Value::Str("equipment"))
                );
                assert_eq!(
                    table.get(4u32).unwrap().get("label"),
                    Some(Value::Str("provisions"))
                );
            }
            "tools/replace.bin" => assert_eq!(bytes, fs::read(overlay_folder.join(id)).unwrap()),
            "tools/base.bin" => {
                assert_eq!(asset.role, Role::Both);
                assert_eq!(bytes, RAW);
            }
            "profile/rules/custom/damage.luau" => {
                assert_eq!(asset.kind, AssetKind::Script);
                assert_eq!(asset.role, Role::Server);
                assert_eq!(bytes, SCRIPT.as_bytes());
            }
            _ => {
                assert_eq!(asset.kind, AssetKind::Profile);
                assert_eq!(bytes, fs::read(base_folder.join(id)).unwrap());
            }
        }
    }
    failed(
        &mut extract(&store, &realm, "tools/remove.bin", &output),
        &["tools/remove.bin", "absent"],
    );

    // T-ARCH-03 covers the resolver's library-level client role filter at M0.
    let mut formats = SupportedFormats::new();
    for kind in [
        AssetKind::Table,
        AssetKind::Profile,
        AssetKind::Script,
        AssetKind::Raw,
    ] {
        formats.support(kind, 1..=1);
    }
    let release = verify_release(
        &fs::read(release(&store)).unwrap(),
        &fs::read(signature(&store)).unwrap(),
        &Realm::read(&realm, false)
            .unwrap()
            .with_channel("test".parse().unwrap()),
        &ReleaseHistory::open(dir.path().join("history.json")).unwrap(),
        &BlobStore::new(&store, Limits::default()),
        &formats,
    )
    .unwrap();
    let script = "profile/rules/custom/damage.luau";
    assert!(
        release
            .resolver()
            .assets_for(Role::Server)
            .any(|asset| asset.entry().id.as_str() == script)
    );
    assert!(
        !release
            .resolver()
            .assets_for(Role::Client)
            .any(|asset| asset.entry().id.as_str() == script)
    );
}

fn flip_last(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(path, bytes).unwrap();
}

// T-ARCH-02, T-PKG-03
#[test]
fn t_m0_tamper_asset_blob() {
    let fixture = Signed::new();
    flip_last(&fixture.asset_blob());
    fixture.corrupt_checks("sample.bin");
}

#[test]
fn t_m0_tamper_package_manifest_blob() {
    let fixture = Signed::new();
    flip_last(&blob(&fixture.root, fixture.package));
    fixture.corrupt_checks(&format!("package base manifest {}", fixture.package));
}

#[test]
fn t_m0_tamper_release_file() {
    let fixture = Signed::new();
    flip_last(&release(&fixture.root));
    fixture.corrupt_checks("test.release");
    failed(
        &mut verify(&fixture.root, &fixture.realm),
        &["no trusted signature", "unknown signer IDs: none\n"],
    );
}

#[test]
fn t_m0_tamper_signature_file() {
    let fixture = Signed::new();
    let signature = signature(&fixture.root);
    let mut bytes = fs::read(&signature).unwrap();
    let prefix = b"\"sig\":\"";
    let start = bytes
        .windows(prefix.len())
        .position(|candidate| candidate == prefix)
        .unwrap()
        + prefix.len();
    bytes[start] = if bytes[start] == b'A' { b'B' } else { b'A' };
    fs::write(signature, bytes).unwrap();
    fixture.corrupt_checks("test.release.sig");
    failed(
        &mut verify(&fixture.root, &fixture.realm),
        &["no trusted signature"],
    );
}

#[test]
fn t_m0_tamper_unknown_signer_rotation_and_rollback() {
    let fixture = Signed::new();
    let other_key = fixture.directory.path().join("other.pem");
    let other_realm = fixture.directory.path().join("other.csrealm");
    realm_file(&other_realm, &keygen(&other_key), "test");
    let history = fixture.directory.path().join("history");
    let release_file = release(&fixture.root);
    let first_release = fs::read(&release_file).unwrap();
    let first_signature = fs::read(signature(&fixture.root)).unwrap();
    let signer_realm = Realm::parse(&fs::read(&fixture.realm).unwrap(), false).unwrap();
    let signer_id = signer_realm.content_keys()[0].id();
    failed(
        &mut verify(&fixture.root, &other_realm),
        &[&format!("unknown signer IDs: {signer_id}\n"), "test.release.sig"],
    );
    failed(
        &mut extract(
            &fixture.root,
            &other_realm,
            "sample.bin",
            &fixture.directory.path().join("out"),
        ),
        &["no trusted signature"],
    );

    success(dated(&mut compose(&fixture.root, 2, &[BASE])));
    success(&mut sign(&release_file, &fixture.key));
    success(&mut sign(&release_file, &other_key));
    success(
        verify(&fixture.root, &fixture.realm)
            .arg("--history-dir")
            .arg(&history),
    );
    success(&mut verify(&fixture.root, &other_realm));

    let asset = fixture.asset_blob();
    let intact = fs::read(&asset).unwrap();
    success(dated(&mut compose(&fixture.root, 3, &[BASE])));
    success(&mut sign(&release_file, &fixture.key));
    flip_last(&asset);
    failed(
        verify(&fixture.root, &fixture.realm)
            .arg("--history-dir")
            .arg(&history),
        &["sample.bin"],
    );
    fs::write(asset, intact).unwrap();
    success(dated(&mut compose(&fixture.root, 2, &[BASE])));
    success(sign(&release_file, &fixture.key).arg("--key").arg(&other_key));
    success(
        verify(&fixture.root, &fixture.realm)
            .arg("--history-dir")
            .arg(&history),
    );
    success(&mut verify(&fixture.root, &other_realm));

    fs::write(release_file, first_release).unwrap();
    fs::write(signature(&fixture.root), first_signature).unwrap();
    failed(
        verify(&fixture.root, &fixture.realm)
            .arg("--history-dir")
            .arg(&history),
        &["rollback refused", "below accepted release 2"],
    );
}

#[test]
fn t_pkg_01_rejects_invalid_ids_and_size_limits() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("store");
    let source = dir.path().join("input");
    descriptor(&source, "base", "[kinds]\nraw = [\"**\"]\n");

    let long = format!("{}/{}", "a".repeat(127), "b".repeat(128));
    for invalid in ["upper/FILE", "café", &long] {
        put(&source, invalid, []);
        failed(&mut build(&source, &out), &[invalid, "asset ID"]);
        fs::remove_file(source.join(invalid)).unwrap();
    }
    // Filesystems normalize . and .. path components and repeated separators. Exercise these IDs in remove.
    for invalid in ["a/../sample", "a/./sample", "a//sample"] {
        descriptor(&source, "base", &format!("remove = [{invalid:?}]\n"));
        failed(&mut build(&source, &out), &["package.toml", invalid, "asset ID"]);
    }
    #[cfg(unix)]
    {
        let invalid = "..\\sample";
        put(&source, invalid, []);
        descriptor(&source, "base", "");
        failed(&mut build(&source, &out), &["sample", "asset ID"]);
        fs::remove_file(source.join(invalid)).unwrap();
    }

    descriptor(&source, "base", "[kinds]\nscript = [\"oversized.luau\"]\n");
    put(&source, "oversized.luau", [0xff; 16]);
    failed(
        build(&source, &out).args(["--set", "pack.max_asset_size=8"]),
        &["oversized.luau", "16 bytes", "limit of 8"],
    );
    failed(
        build(&source, &out).args(["--set", "pack.max_assets_per_package=0"]),
        &["oversized.luau", "assets per package", "limit of 0"],
    );
    assert!(!out.exists());

    fs::remove_file(source.join("oversized.luau")).unwrap();
    descriptor(&source, "base", "[kinds]\nraw = [\"**\"]\n");
    put(&source, "small.bin", [0xfe]);
    failed(
        build(&source, &out).args(["--set", "pack.max_manifest_size=160"]),
        &["package.toml", "manifest byte size", "limit of 160"],
    );
    assert!(!out.join("packages/base/1.0.0.manifest").exists());
    failed(
        build(&source, &out).args(["--set", "pack.max_manifest_size=1"]),
        &["package.toml", "limit of 1"],
    );
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, at: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, result);
            } else {
                result.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

#[test]
fn t_pkg_02_t_arch_02_deduplication_and_determinism() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for (root, names) in [(&first, ["a.bin", "z.bin"]), (&second, ["z.bin", "a.bin"])] {
        let input = root.join("input");
        let overlay = root.join("overlay");
        let out = root.join("out");
        descriptor(&input, "base", "[kinds]\nraw = [\"**\"]\n");
        descriptor(&overlay, "overlay", "[kinds]\nraw = [\"**\"]\n");
        for name in names {
            put(&input, name, RAW);
            put(&overlay, name, RAW);
        }
        let modified = if root == &first { 1 } else { 2 };
        // Setting file times needs a writable handle on Windows; a read-only one is refused.
        fs::OpenOptions::new()
            .write(true)
            .open(input.join("z.bin"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified))
            .unwrap();
        success(&mut build(&input, &out));
        success(&mut build(&overlay, &out));
        let before = snapshot(&out);
        // Two manifests, two index entries and a single asset blob.
        assert_eq!(before.len(), 5);
        assert_eq!(before.keys().filter(|path| path.starts_with("blobs")).count(), 3);
        assert!(blob(&out, BlobHash::digest(RAW)).exists());
        success(&mut build(&input, &out));
        success(&mut build(&overlay, &out));
        assert_eq!(snapshot(&out), before);
        success(compose(&out, 1, &[BASE, OVERLAY]).env("SOURCE_DATE_EPOCH", "1767225600"));
        assert_eq!(
            ReleaseManifest::decode_zstd(&fs::read(release(&out)).unwrap(), &Limits::default())
                .unwrap()
                .created()
                .unix_timestamp(),
            1_767_225_600
        );
    }
    assert_eq!(snapshot(&first.join("out")), snapshot(&second.join("out")));
}

#[test]
fn t_pkg_04_refuses_invalid_release_stacks_and_unvalidated_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let one = dir.path().join("one");
    let two = dir.path().join("two");
    descriptor(&one, "base", "[depends]\nabsent = \"^1.0\"\n");
    success(&mut build(&one, &root));
    failed(
        dated(&mut compose(&root, 1, &[BASE])),
        &["base", "requires absent", "no matching package"],
    );
    assert!(!release(&root).exists());

    descriptor(&one, "base", "");
    descriptor(&two, "overlay", "");
    let minimal = "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"3.0\"\n";
    put(&one, "profile/profile.toml", minimal);
    put(&two, "profile/profile.toml", minimal);
    success(&mut build(&one, &root));
    success(&mut build(&two, &root));
    failed(
        dated(&mut compose(&root, 1, &[BASE, OVERLAY])),
        &["base", "overlay", "both carry profiles"],
    );
    failed(
        dated(compose(&root, 1, &[BASE, OVERLAY]).args(["--set", "pack.max_packages_per_release=1"])),
        &["packages per release", "limit of 1"],
    );

    put(&two, "bad.ktx2", "unvalidated format");
    // A kind rule is a fallback and cannot override built-in kinds.
    descriptor(&two, "overlay", "[kinds]\nraw = [\"**\"]\n");
    failed(&mut build(&two, &root), &["bad.ktx2", "KTX2"]);
    // A package produced by a future tool can already contain the kind.
    let store = BlobStore::new(&root, Limits::default());
    let mut builder = PackageBuilder::new(&store, "future".parse().unwrap(), VERSION.parse().unwrap());
    builder
        .add_asset(PackageAsset {
            id: "bad.ktx2".parse().unwrap(),
            kind: AssetKind::Texture,
            format: 2,
            role: Role::Both,
            bytes: b"unvalidated format",
            already_compressed: false,
        })
        .unwrap();
    let (_, hash) = builder.build().unwrap();
    put(&root, "packages/future/1.0.0.manifest", format!("{hash}\n"));
    failed(
        dated(&mut compose(&root, 1, &["future@1.0.0"])),
        &["bad.ktx2", "unsupported texture format version 2"],
    );
}

#[test]
fn t_pkg_082_rejects_misplaced_string_sources() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    descriptor(&input, "base", "[kinds]\nraw = [\"**\"]\n");
    put(&input, "strings/en.toml", "unvalidated format");
    failed(
        &mut build(&input, &root),
        &["strings/en.toml", "strings/<lang>/<namespace>.toml"],
    );
}

#[test]
fn t_pkg_082_builds_tables_in_subfolders() {
    // PKG-082 maps `tables/**.toml` and `tables/**.csv` to tables; the name keeps its folders (TBL-001), and the
    // profile schema sits at the same path under `profile/tables/` (TBL-010).
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(
        &input,
        "profile/profile.toml",
        PROFILE.replace(r#""test_groups"]"#, r#""test_groups", "region/groups"]"#),
    );
    put(&input, "profile/tables/region/groups.schema.toml", GROUP_SCHEMA);
    put(&input, "tables/region/groups.csv", GROUPS_CSV);
    success(&mut build(&input, &root));
    let entries = inspect(&root, ["--package", BASE]);
    assert!(
        entries
            .iter()
            .any(|entry| entry.id.as_str() == "tables/region/groups.cstbl"),
        "{entries:?}"
    );
}

#[test]
fn t_tbl_022_build_checks_local_refs_and_release_checks_external_refs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let profile = dir.path().join("profile");
    let items = dir.path().join("items");
    let removing = dir.path().join("removing");
    base(&profile, &ITEMS_TOML.replace("group = 4", "group = 5"));
    failed(
        &mut build(&profile, &root),
        &[
            "tables/test_items.toml:3:",
            "column \"group\"",
            "missing key 5",
            "test_groups",
        ],
    );
    fs::remove_file(profile.join("tables/test_items.toml")).unwrap();
    success(&mut build(&profile, &root));

    put(&items, "tables/test_items.toml", ITEMS_TOML);
    descriptor(&items, "items", "");
    failed(
        &mut build(&items, &root),
        &["tables/test_items.toml", "requires --profile"],
    );
    failed(
        build(&items, &root).arg("--profile").arg(&profile),
        &["base@1.0.0", "must match a dependency"],
    );
    descriptor(&items, "items", "[depends]\nbase = \"^1.0\"\n");
    let items_spec = "items@1.0.0";
    success(build(&items, &root).arg("--profile").arg(&profile));
    success(dated(&mut compose(&root, 1, &[BASE, items_spec])));

    put(&items, "tables/unknown.csv", "id\n1\n");
    failed(
        build(&items, &root).arg("--profile").arg(&profile),
        &["tables/unknown.csv", "no effective schema"],
    );
    fs::remove_file(items.join("tables/unknown.csv")).unwrap();

    descriptor(
        &removing,
        "removing",
        "overlays = [\"base\"]\nremove = [\"tables/test_groups.cstbl\"]\n",
    );
    success(&mut build(&removing, &root));
    failed(
        dated(&mut compose(&root, 2, &[BASE, items_spec, "removing@1.0.0"])),
        &[
            "tables/test_items.cstbl",
            "row key 42",
            "column \"group\"",
            "missing key 4",
        ],
    );
}

#[test]
fn map_413_build_defers_shop_numbers_until_items_are_available() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let shops = dir.path().join("shops");
    descriptor(&shops, "base", "");
    put(
        &shops,
        "profile/profile.toml",
        "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'",
    );
    put(&shops, "tables/shops.csv", "id\n1\n");
    put(
        &shops,
        "tables/shop_items.csv",
        "shop,item,page,place\n1,20,0,0\n",
    );
    success(&mut build(&shops, &root));

    let items = dir.path().join("items");
    for (package, number) in [("wrong-items", 21), ("matching-items", 20)] {
        descriptor(&items, package, "[depends]\nbase = \"^1.0\"\n");
        put(
            &items,
            "tables/items.csv",
            format!("id,name\n{number},test.tool\n"),
        );
        success(build(&items, &root).arg("--profile").arg(&shops));
    }

    failed(
        dated(&mut compose(&root, 1, &[BASE, "wrong-items@1.0.0"])),
        &["tables/shop_items.cstbl", "column item: unknown item number 20"],
    );
    success(dated(&mut compose(&root, 1, &[BASE, "matching-items@1.0.0"])));
}

#[test]
fn t_tbl_005_compound_references_at_build_and_release() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let profile = dir.path().join("profile");
    let child = dir.path().join("child");
    base(&profile, ITEMS_TOML);
    put(
        &profile,
        "profile/profile.toml",
        PROFILE.replace(r#""test_groups"]"#, r#""test_groups", "targets", "links"]"#),
    );
    put(
        &profile,
        "profile/tables/targets.schema.toml",
        r#"
key = ["group", "active"]
[[column]]
name = "group"
type = "u32"
[[column]]
name = "active"
type = "bool"
"#,
    );
    put(
        &profile,
        "profile/tables/links.schema.toml",
        r#"
[[ref]]
columns = ["group", "active"]
table = "targets"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "group"
type = "u32"
[[column]]
name = "active"
type = "bool"
nullable = true
"#,
    );
    put(
        &profile,
        "tables/targets.toml",
        "[[row]]\ngroup = 7\nactive = false\n",
    );
    let links = "tables/links.toml";
    let missing = "[[row]]\nid = 42\ngroup = 7\nactive = true\n";
    put(&profile, links, missing);
    failed(
        &mut build(&profile, &root),
        &[
            "tables/links.toml:3:9:",
            "column \"group\"",
            "missing key (7, true)",
            "targets",
        ],
    );
    fs::remove_file(profile.join(links)).unwrap();
    success(&mut build(&profile, &root));

    descriptor(&child, "child", "[depends]\nbase = \"^1.0\"\n");
    put(&child, links, missing);
    success(build(&child, &root).arg("--profile").arg(&profile));
    failed(
        dated(&mut compose(&root, 1, &[BASE, "child@1.0.0"])),
        &[
            "tables/links.cstbl",
            "table links",
            "row key 42",
            "column \"group\"",
            "missing key (7, true)",
        ],
    );

    descriptor(&child, "valid-child", "[depends]\nbase = \"^1.0\"\n");
    put(
        &child,
        links,
        format!(
            "{}\n[[row]]\nid = 43\ngroup = 999\n",
            missing.replace("true", "false")
        ),
    );
    success(build(&child, &root).arg("--profile").arg(&profile));
    success(dated(&mut compose(&root, 2, &[BASE, "valid-child@1.0.0"])));
}

#[test]
fn t_pkg_091_profile_and_script_are_validated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(&input, "profile/rules/custom/damage.luau", [0xff]);
    failed(
        &mut build(&input, &root),
        &["profile/rules/custom/damage.luau", "UTF-8"],
    );
    put(&input, "profile/rules/custom/damage.luau", SCRIPT);
    // A value file for an unregistered group must fail engine-schema validation.
    put(
        &input,
        "profile/profile.toml",
        format!("{PROFILE}\nvalues = [\"movement\"]\n"),
    );
    put(&input, "profile/movement.toml", "walk_speed = 2.0\n");
    failed(
        &mut build(&input, &root),
        &["profile/movement.toml", "defines no profile entries"],
    );
}

#[test]
fn t_arch_055_build_and_release_validate_rule_exports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(&input, "profile/profile.toml", PROFILE);

    success(&mut build(&input, &root));
    success(dated(&mut compose(&root, 1, &[BASE])));
    assert!(release(&root).is_file());
}

#[test]
fn t_arch_055_build_rejects_invalid_rule_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(&input, "profile/profile.toml", PROFILE);
    let file = "profile/rules/custom/damage.luau";
    let duplicate = "profile/rules/custom/duplicate.luau";

    put(&input, file, "return { unknown_rule = function() end }");
    failed(
        &mut build(&input, &root),
        &[file, "the engine defines no rule `unknown_rule`"],
    );

    put(&input, file, SCRIPT);
    put(&input, duplicate, SCRIPT);
    failed(
        &mut build(&input, &root),
        &[file, duplicate, "damage", "rule already exported"],
    );

    fs::remove_file(input.join(duplicate)).unwrap();
    put(&input, file, "return { damage = function(");
    failed(&mut build(&input, &root), &[file, "Expected"]);
}

#[test]
fn t_pkg_073_bounds_compiled_table_output() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    descriptor(&input, "base", "");
    put(
        &input,
        "profile/profile.toml",
        PROFILE.replace("\"test_items\", \"test_groups\"", "\"wide\""),
    );
    put(
        &input,
        "profile/tables/wide.schema.toml",
        r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "wide"
type = "array<u64, 65535>"
nullable = true
"#,
    );
    put(&input, "tables/wide.toml", "[[row]]\nid = 1\n");
    failed(
        build(&input, &dir.path().join("out")).args(["--set", "pack.max_asset_size=512"]),
        &["tables/wide.toml", "compiled table is", "limit is 512"],
    );
}

#[test]
fn diff_one_table_row_is_one_blob() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("input");
    let old = dir.path().join("old");
    let new = dir.path().join("new");
    base(&folder, ITEMS_TOML);
    success(&mut build(&folder, &old));
    success(dated(&mut compose(&old, 1, &[BASE])));
    put(
        &folder,
        "tables/test_items.toml",
        ITEMS_TOML.replace("quantity = 8", "quantity = 9"),
    );
    success(&mut build(&folder, &new));
    success(dated(&mut compose(&new, 2, &[BASE])));
    let table: AssetId = "tables/test_items.cstbl".parse().unwrap();
    let entry = inspect(&new, ["--release", "test"])
        .into_iter()
        .find(|entry| entry.id == table)
        .unwrap();
    let output = success(cmd().arg("diff").arg(old).arg(new).args(["--channel", "test"]));
    let (resolved, _) = output.split_once("\nupdate_objects\n").unwrap();
    assert_eq!(
        resolved,
        format!(
            "changed\t{table}\ndownload_blobs\t1\ndownload_size\t{}\n",
            entry.stored_size
        )
    );
}

#[test]
fn diff_uses_public_package_references_for_updates_and_all_references_for_retention() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let overlay = dir.path().join("overlay");
    let old = dir.path().join("old");
    let new = dir.path().join("new");
    descriptor(
        &input,
        "base",
        "[kinds]\nraw = [\"**\"]\n[roles]\nserver = [\"private/**\"]\nclient = [\"client/**\"]\n",
    );
    descriptor(
        &overlay,
        "overlay",
        "overlays = [\"base\"]\nremove = [\"client/masked.bin\"]\n[kinds]\nraw = [\"**\"]\n",
    );
    put(&overlay, "stable.bin", "unchanged overlay");
    put(&input, "client/masked.bin", "old masked");
    put(&input, "client/demoted.bin", "now private");
    put(&input, "private/promoted.bin", "now public");
    put(&input, "private/retired.bin", "old secret");
    let old_manifest = success(&mut build(&input, &old));
    success(&mut build(&overlay, &old));
    success(dated(&mut compose(&old, 1, &[BASE, OVERLAY])));

    fs::remove_file(input.join("client/demoted.bin")).unwrap();
    fs::remove_file(input.join("private/retired.bin")).unwrap();
    put(&input, "client/masked.bin", "new masked");
    put(&input, "client/promoted.bin", "now public");
    put(&input, "private/demoted.bin", "now private");
    put(&input, "private/secret.bin", "new secret");
    let new_manifest: BlobHash = success(&mut build(&input, &new)).trim().parse().unwrap();
    success(&mut build(&overlay, &new));
    success(dated(&mut compose(&new, 2, &[BASE, OVERLAY])));
    fs::remove_dir_all(new.join("packages")).unwrap();

    let output = success(cmd().arg("diff").arg(old).arg(&new).args(["--channel", "test"]));
    let (_, objects) = output.split_once("\nupdate_objects\n").unwrap();
    let (update, retention) = objects.split_once("\n\nunreferenced_blobs\n").unwrap();
    let mut expected_assets = ["new masked", "now public"].map(|text| {
        let hash = BlobHash::digest(text.as_bytes());
        let stored_size = fs::metadata(blob(&new, hash)).unwrap().len();
        format!("asset_blob\t{hash}\t{stored_size}")
    });
    expected_assets.sort_unstable();
    let manifest_size = fs::metadata(blob(&new, new_manifest)).unwrap().len();
    let expected_manifest = format!("package_manifest\t{new_manifest}\t{manifest_size}");
    assert_eq!(
        update.lines().skip(2).collect::<Vec<_>>(),
        [&expected_manifest, &expected_assets[0], &expected_assets[1]]
    );
    let mut expected_retention = [
        old_manifest.trim().to_owned(),
        BlobHash::digest(b"old masked").to_string(),
        BlobHash::digest(b"old secret").to_string(),
    ];
    expected_retention.sort_unstable();
    assert_eq!(retention, expected_retention.join("\n") + "\n");
}

#[test]
fn t_arch_06_configuration_layers_and_schema() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pack.toml");
    fs::write(&file, "[pack]\ncompression_level = 3\n").unwrap();
    let default = success(cmd().args(["config", "dump"]));
    assert!(default.contains("pack.compression_level = 19 [default]"));
    let from_file = success(cmd().args(["config", "dump", "--config"]).arg(&file));
    assert!(from_file.contains("pack.compression_level = 3 [file"));
    let from_env = success(
        cmd()
            .args(["config", "dump", "--config"])
            .arg(&file)
            .env("CS_PACK_COMPRESSION_LEVEL", "5"),
    );
    assert!(from_env.contains("pack.compression_level = 5 [environment CS_PACK_COMPRESSION_LEVEL]"));
    let from_flag = success(
        cmd()
            .args(["config", "dump", "--config"])
            .arg(&file)
            .env("CS_PACK_COMPRESSION_LEVEL", "5")
            .args(["--set", "pack.compression_level=7"]),
    );
    assert!(from_flag.contains("pack.compression_level = 7 [flag --set]"));
    let schema = success(cmd().args(["config", "schema"]));
    for key in [
        "compression_level",
        "max_asset_size",
        "max_manifest_size",
        "max_assets_per_package",
        "max_packages_per_release",
    ] {
        assert!(schema.contains(&format!("pack.{key} (integer)")));
    }
    failed(
        cmd().args(["config", "dump", "--set", "pack.unknown=1"]),
        &["unknown configuration key", "pack.unknown"],
    );
    failed(
        cmd().args(["config", "dump", "--set", "pack.max_asset_size=-1"]),
        &["invalid value", "pack.max_asset_size"],
    );
}

// FXF-013, PKG-091: effects are validated at build (local targets) and at release (every target).
#[test]
fn t_fxf_013_effect_refs_checked_at_build_and_release() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let fx = dir.path().join("fx");
    descriptor(&fx, "fx", "");
    put(
        &fx,
        "fx/spark.csfxplug",
        "[[entry]]\neffect = 'fx/spark.cseffect'\njoint = 0\n",
    );
    // The bundle is absent from the package: build defers it, release requires it.
    success(&mut build(&fx, &root));
    failed(
        dated(&mut compose(&root, 1, &["fx@1.0.0"])),
        &["fx/spark.cseffect"],
    );

    let bundle = cs_formats::effect::write(&cs_formats::effect::Effect {
        life: 0.0,
        speed: 0.0,
        shake_delay: 0.0,
        forward: 1,
        flags: 0,
        parts: Vec::new(),
    })
    .unwrap();
    put(&fx, "fx/spark.cseffect", &bundle);
    success(&mut build(&fx, &root));
    success(dated(&mut compose(&root, 2, &["fx@1.0.0"])));

    put(&fx, "fx/broken.cseffect", b"not an effect");
    failed(&mut build(&fx, &root), &["fx/broken.cseffect"]);
}

#[test]
fn t_str_01_release_catalog_falls_back() {
    use cs_formats::strings;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&input, "base", "");
    put(&input, "strings/en/ui.toml", "ui.ok = 'OK'\nui.cancel = 'Cancel'");
    put(&input, "strings/en/item.toml", "item.name = 'Lantern'");
    put(&input, "strings/ko/ui.toml", "ui.ok = '확인'");
    success(&mut build(&input, &root));
    success(dated(&mut compose(&root, 1, &[BASE])));

    let entries = inspect(&root, ["--release", "test"]);
    let store = BlobStore::new(&root, Limits::default());
    let mut catalog = strings::Catalog::new(strings::DEFAULT_LANGUAGE).unwrap();
    assert_eq!(entries.len(), 3);
    for entry in entries {
        assert_eq!(entry.kind, AssetKind::Strings);
        assert_eq!(entry.format, strings::FORMAT_VERSION);
        catalog
            .insert(entry.id.as_str(), store.read_asset(&entry).unwrap())
            .unwrap();
    }
    assert_eq!(catalog.resolve("KO", "ui.ok").text, "확인");
    assert_eq!(catalog.resolve("ko", "ui.cancel").text, "Cancel");
    assert_eq!(catalog.resolve("ko", "ui.cancel").language, "en");
    assert_eq!(catalog.resolve("ko", "item.name").text, "Lantern");
    assert_eq!(catalog.resolve("ko", "ui.absent").text, "[ui.absent]");
}

#[test]
fn t_str_06_build_is_deterministic_and_checks_sources() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    let out_a = dir.path().join("out_a");
    let out_b = dir.path().join("out_b");
    descriptor(&first, "base", "");
    descriptor(&second, "base", "");
    let ui = "strings/pt-br/ui.toml";
    let item = "strings/pt-br/item.toml";
    put(
        &first,
        ui,
        r#"
"ui.ok.tip" = "{unfinished"
ui.ok = "OK"
ui.menu.quit = "Quit"
"#,
    );
    put(&first, item, "item.name = 'Lantern'");
    put(&second, item, "'item.name' = 'Lantern'");
    put(
        &second,
        ui,
        r#"
"ui.ok.tip" = "{unfinished"
[ui.menu]
quit = "Quit"
[ui]
ok = "OK"
"#,
    );

    let result = build(&first, &out_a).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let warning = String::from_utf8(result.stderr).unwrap();
    for expected in ["ui.toml", "ui.ok.tip", "malformed placeholder"] {
        assert!(warning.contains(expected), "{warning}");
    }
    success(&mut build(&second, &out_b));
    assert_eq!(snapshot(&out_a), snapshot(&out_b));
    failed(
        build(&first, &out_a).args(["--set", "pack.max_asset_size=80"]),
        &["item.toml", "limit of 80 bytes"],
    );

    for (source, message) in [
        ("ui.ok = 1", "expected text"),
        ("ui.ok = ['OK']", "expected text"),
        ("ui.ok = 'OK'\nui.ok = 'Again'", "duplicate key"),
        ("'ui.ok' = 'OK'\n[ui]\nok = 'Again'", "defined more than once"),
        ("'ui..ok' = 'OK'", "invalid string ID"),
        ("'ui' = 'OK'", "followed by a dot"),
        ("item.ok = 'OK'", "must start with"),
        (r#"ui.ok = "\u0000""#, "contain no NUL"),
    ] {
        put(&first, ui, source);
        failed(&mut build(&first, &out_a), &["ui.toml", message]);
    }
    fs::remove_file(first.join(ui)).unwrap();
    let uppercase = "strings/en-US/ui.toml";
    put(&first, uppercase, "ui.ok = 'OK'");
    failed(&mut build(&first, &out_a), &["en-US", "asset ID"]);
    fs::remove_dir_all(first.join("strings/en-US")).unwrap();

    let store = BlobStore::new(&out_b, Limits::default());
    let entries = inspect(&out_b, ["--package", BASE]);
    let compiled_ui = entries
        .iter()
        .find(|entry| entry.id.as_str() == "strings/pt-br/ui.csstr")
        .unwrap();
    let bytes = store.read_asset(compiled_ui).unwrap();
    let at = first.join("strings/pt-br");
    put(&at, "other.csstr", &bytes);
    failed(
        &mut build(&first, &out_a),
        &["other.csstr", "expected strings/pt-br/ui.csstr"],
    );
    fs::remove_file(at.join("other.csstr")).unwrap();

    put(&at, "ui.csstr", &bytes);
    let result = build(&first, &out_a).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("ui.ok.tip: malformed placeholder")
    );
    put(&first, ui, "ui.ok = 'OK'");
    failed(
        &mut build(&first, &out_a),
        &["both produce asset strings/pt-br/ui.csstr"],
    );
}

// STR-005A (Q-1722): declared arguments reach the compiled asset, a placeholder a declaration lacks warns without
// failing, in any language, and a bad declaration fails the build naming the file and the key.
#[test]
fn str_005a_build_writes_declarations_and_warns_for_undeclared_placeholders() {
    use cs_formats::strings;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "strings/en/note.toml",
        r#"
note.won = { text = "{winner} beat {loser} at {place}", args = ["place", "winner"] }
note.full = { text = "{a} and {b}", args = ["b", "a"] }
note.plain = "{x} then {y}"
"#,
    );
    put(
        &input,
        "strings/de/note.toml",
        "[note]\nwon = { text = '{winner} {loser} {loser}', args = ['place', 'winner'] }\nfull = '{b} {a}'",
    );
    let result = build(&input, &out).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let stderr = String::from_utf8(result.stderr).unwrap();
    let mut warnings: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains("declared args"))
        .collect();
    warnings.sort_unstable();
    assert_eq!(
        warnings,
        [
            "warning: strings/de/note.toml: string note.won (de): placeholder {loser} is not among its declared args",
            "warning: strings/en/note.toml: string note.won (en): placeholder {loser} is not among its declared args",
        ],
        "{stderr}"
    );

    let store = BlobStore::new(&out, Limits::default());
    let mut catalog = strings::Catalog::new(strings::DEFAULT_LANGUAGE).unwrap();
    for entry in inspect(&out, ["--package", BASE]) {
        assert_eq!(entry.format, strings::FORMAT_VERSION);
        let bytes = store.read_asset(&entry).unwrap();
        if entry.id.as_str() == "strings/de/note.csstr" {
            let table = strings::read(bytes.as_slice(), entry.id.as_str()).unwrap();
            assert_eq!(table.args("note.won"), Some(vec!["place", "winner"]));
            assert_eq!(table.args("note.full"), None);
        }
        catalog.insert(entry.id.as_str(), bytes).unwrap();
    }
    assert_eq!(catalog.args("note.won"), Some(vec!["place", "winner"]));
    assert_eq!(catalog.args("note.full"), Some(vec!["b", "a"]));
    assert_eq!(catalog.args("note.plain"), None);

    let note = "strings/en/note.toml";
    for (source, message) in [
        (
            "note.a = { text = 'x', args = ['1st'] }",
            "\"1st\" is not a placeholder name",
        ),
        (
            "note.a = { text = 'x', args = ['n', 'n'] }",
            "\"n\" is declared more than once",
        ),
        (
            "note.a = { text = 'x', args = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i'] }",
            "found 9",
        ),
        ("note.a = { args = ['n'] }", "exactly `text`"),
    ] {
        put(&input, note, source);
        failed(
            &mut build(&input, &out),
            &[note, "\"note.a\"", "invalid argument declaration", message],
        );
    }
}

// STR-005A (Q-1723): a declaration belongs to the key, made in the default language. A translation that repeats it
// unchanged, or declares nothing, builds; one whose declaration differs, or that declares a key the default
// language does not, fails the build naming the file, key and language, from a source table or a compiled one.
#[test]
fn str_005a_q1723_translation_declarations_only_repeat_the_default_language() {
    use cs_formats::strings;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "strings/en/note.toml",
        "note.won = { text = '{winner} beat {loser}', args = ['winner', 'loser'] }\nnote.plain = '{x}'",
    );
    let repeat =
        "note.won = { text = '{loser} von {winner}', args = ['winner', 'loser'] }\nnote.plain = '[{x}]'";
    let differing = "note.won = { text = '{loser} von {winner}', args = ['loser', 'winner'] }";
    let extra = "note.won = '{loser} von {winner}'\nnote.plain = { text = '[{x}]', args = ['x'] }";
    put(&input, "strings/de/note.toml", repeat);
    put(
        &input,
        "strings/fr/note.toml",
        "note.won = '{winner} bat {loser}'",
    );
    success(&mut build(&input, &out));

    let differs = |file: &'static str| {
        [
            file,
            "string note.won (de)",
            r#"declares args ["loser", "winner"], but the default language (en) declares ["winner", "loser"]"#,
            "may only repeat",
        ]
    };
    let undeclared = |file: &'static str, key: &'static str, language: &'static str| {
        [file, key, language, "but the default language (en) declares none"]
    };
    put(&input, "strings/de/note.toml", differing);
    failed(&mut build(&input, &out), &differs("strings/de/note.toml"));
    put(&input, "strings/de/note.toml", extra);
    failed(
        &mut build(&input, &out),
        &undeclared("strings/de/note.toml", "string note.plain", "(de)"),
    );

    // The same translations, supplied compiled.
    fs::remove_file(input.join("strings/de/note.toml")).unwrap();
    let compiled = |source: &str| {
        strings::write(&strings::parse_source("de", "note", source.as_bytes()).unwrap()).unwrap()
    };
    put(&input, "strings/de/note.csstr", compiled(repeat));
    success(&mut build(&input, &out));
    put(&input, "strings/de/note.csstr", compiled(differing));
    failed(&mut build(&input, &out), &differs("strings/de/note.csstr"));
    put(&input, "strings/de/note.csstr", compiled(extra));
    failed(
        &mut build(&input, &out),
        &undeclared("strings/de/note.csstr", "string note.plain", "(de)"),
    );
    put(&input, "strings/de/note.csstr", compiled(repeat));

    // A translation namespace the default language lacks entirely may not declare either.
    put(
        &input,
        "strings/fr/tip.toml",
        "tip.hint = { text = '{a}', args = ['a'] }",
    );
    failed(
        &mut build(&input, &out),
        &undeclared("strings/fr/tip.toml", "string tip.hint", "(fr)"),
    );
    put(&input, "strings/fr/tip.toml", "tip.hint = '{a}'");
    success(&mut build(&input, &out));

    // An overlay's translation is checked against the default language of the release it joins.
    let overlay = dir.path().join("overlay");
    descriptor(&overlay, "overlay", "overlays = ['base']");
    put(&overlay, "strings/de/note.toml", differing);
    success(&mut build(&overlay, &out));
    failed(
        dated(&mut compose(&out, 1, &[BASE, OVERLAY])),
        &differs("strings/de/note.csstr"),
    );
    put(&overlay, "strings/de/note.toml", repeat);
    success(&mut build(&overlay, &out));
    success(dated(&mut compose(&out, 1, &[BASE, OVERLAY])));
}

// STR-005A (Q-2628): an engine key's text that gives a name a format one of the name's kinds can't fill warns, once
// per placeholder and naming the file, key, language, placeholder and kind, from a source table or a compiled one in
// any language, and still builds. Formats the kinds take (`{seconds:time}` and `{seconds:int}` for seconds given as
// whole seconds) do not warn, nor does a key outside the engine's catalogues.
#[test]
fn str_005a_q2628_build_warns_for_formats_an_engine_keys_kinds_cannot_fill() {
    use cs_formats::strings;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "strings/en/server.toml",
        "server.shutdown_countdown = 'Closing in {seconds:time} ({seconds:int} s)'\nserver.note = '{name:int}'",
    );
    put(
        &input,
        "strings/en/report.toml",
        "report.new = '{reporter:int} reported {name} ({reporter:int})'",
    );
    let compiled = strings::parse_source(
        "de",
        "report",
        "report.new = '{reporter} meldete {name:.1}'".as_bytes(),
    );
    put(
        &input,
        "strings/de/report.csstr",
        strings::write(&compiled.unwrap()).unwrap(),
    );
    let result = build(&input, &out).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let stderr = String::from_utf8(result.stderr).unwrap();
    let mut warnings: Vec<_> = stderr
        .lines()
        .filter(|line| line.ends_with("(STR-005A)"))
        .collect();
    warnings.sort_unstable();
    assert_eq!(
        warnings,
        [
            "warning: strings/de/report.csstr: string report.new (de): placeholder {name:.1}: the client gives {name} \
             text values, which that format can't fill (STR-005A)",
            "warning: strings/en/report.toml: string report.new (en): placeholder {reporter:int}: the client gives \
             {reporter} text values, which that format can't fill (STR-005A)",
        ],
        "{stderr}"
    );
}

/// The `warning:` lines of a successful build that name a missing string.
fn missing_string_warnings(command: &mut Command) -> Vec<String> {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("warning: ") && line.contains(": missing string "))
        .map(str::to_owned)
        .collect()
}

/// The string ID a missing-string warning names.
fn missing_string_id(warning: &str) -> &str {
    let (_, rest) = warning.split_once(": missing string ").unwrap();
    rest.split_once(' ').unwrap().0
}

// STR-004: each string the client can show that the default language lacks is named once, by the profile's mapping.
#[test]
fn str_004_build_warns_once_for_each_shown_string_the_default_language_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "strings/en/settings.toml",
        "settings.unsaved = 'Apply the changes?'",
    );
    put(
        &input,
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
    );
    put(
        &input,
        "profile/ui/settings.toml",
        "[messages]\n\"settings.display_failed\" = \"display.failed\"\n",
    );

    let warnings = missing_string_warnings(&mut build(&input, &out));
    let named = |id: &str| {
        warnings
            .iter()
            .filter(|line| missing_string_id(line) == id)
            .count()
    };
    assert!(
        warnings.iter().any(|line| line
            == "warning: strings/en/settings.toml: missing string settings.display_recovered (SET-064): \
                the client shows [settings.display_recovered]"),
        "{warnings:#?}"
    );
    assert!(
        warnings.iter().any(|line| line
            .starts_with("warning: strings/en/display.toml: missing string display.failed (SET-064)")),
        "{warnings:#?}"
    );
    for id in [
        "settings.display_recovered",
        "display.failed",
        "front.login.bad_credentials",
        "hud.vitals.value",
        "controls.attack_start",
        "items.cannot_equip",
    ] {
        assert_eq!(named(id), 1, "{id}: {warnings:#?}");
    }
    // Defined, mapped elsewhere, optional, or with built-in English text.
    for id in [
        "settings.unsaved",
        "settings.display_failed",
        "settings.save_failed",
        "hud.cmd.unavailable",
        "items.money_text",
    ] {
        assert_eq!(named(id), 0, "{id}: {warnings:#?}");
    }
    let mut ids: Vec<_> = warnings.iter().map(|line| missing_string_id(line)).collect();
    ids.dedup();
    assert_eq!(ids.len(), warnings.len(), "{warnings:#?}");

    // No strings in the default language: nothing to compare against.
    fs::remove_file(input.join("strings/en/settings.toml")).unwrap();
    put(
        &input,
        "strings/pt-br/settings.toml",
        "settings.unsaved = 'Aplicar?'",
    );
    assert_eq!(
        missing_string_warnings(&mut build(&input, &out)),
        Vec::<String>::new()
    );
}

// STR-004: a package that defines every string the first build named builds without a missing-string warning.
#[test]
fn str_004_build_is_quiet_when_every_shown_string_is_defined() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "strings/en/settings.toml",
        "settings.unsaved = 'Apply the changes?'",
    );

    let warnings = missing_string_warnings(&mut build(&input, &out));
    let mut files = BTreeMap::<String, String>::new();
    files.insert(
        "settings".into(),
        "settings.unsaved = 'Apply the changes?'\n".into(),
    );
    for warning in &warnings {
        let id = missing_string_id(warning);
        let namespace = id.split_once('.').unwrap().0;
        files
            .entry(namespace.into())
            .or_default()
            .push_str(&format!("{id:?} = 'Synthetic text'\n"));
    }
    assert!(
        files["settings"].contains("settings.display_recovered"),
        "{warnings:#?}"
    );
    for (namespace, source) in files {
        put(&input, &format!("strings/en/{namespace}.toml"), source);
    }
    assert_eq!(
        missing_string_warnings(&mut build(&input, &out)),
        Vec::<String>::new()
    );
}

#[test]
fn t_str_06_overlay_replaces_one_namespace() {
    use cs_formats::strings;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let overlay = dir.path().join("overlay");
    let root = dir.path().join("store");
    descriptor(&base, "base", "");
    descriptor(&overlay, "overlay", "overlays = ['base']");
    put(&base, "strings/en/ui.toml", "ui.ok = 'OK'\nui.cancel = 'Cancel'");
    put(&base, "strings/en/item.toml", "item.name = 'Lantern'");
    put(&overlay, "strings/en/ui.toml", "ui.ok = 'Continue'");
    put(&overlay, "strings/en/quest.toml", "quest.name = 'First step'");
    success(&mut build(&base, &root));
    success(&mut build(&overlay, &root));
    success(dated(&mut compose(&root, 1, &[BASE, OVERLAY])));

    let assets = inspect(&root, ["--release", "test"]);
    let base_assets = inspect(&root, ["--package", BASE]);
    assert_eq!(assets.len(), 3);
    assert_eq!(assets[0].id.as_str(), "strings/en/item.csstr");
    assert_eq!(assets[0].hash, base_assets[0].hash);
    let store = BlobStore::new(&root, Limits::default());
    let mut catalog = strings::Catalog::new("en").unwrap();
    for entry in assets {
        catalog
            .insert(entry.id.as_str(), store.read_asset(&entry).unwrap())
            .unwrap();
    }
    assert_eq!(catalog.resolve("en", "ui.ok").text, "Continue");
    assert_eq!(catalog.resolve("en", "ui.cancel").text, "[ui.cancel]");
    assert_eq!(catalog.resolve("en", "item.name").text, "Lantern");
    assert_eq!(catalog.resolve("en", "quest.name").text, "First step");
}

#[test]
fn t_str_06_release_requires_its_profile_default_language() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let overlay = dir.path().join("overlay");
    let root = dir.path().join("store");
    descriptor(&base, "base", "");
    success(&mut build(&base, &root));
    success(dated(&mut compose(&root, 1, &[BASE])));
    put(&base, "strings/pt-br/ui.toml", "ui.ok = 'Continuar'");
    success(&mut build(&base, &root));
    failed(
        dated(&mut compose(&root, 2, &[BASE])),
        &["no strings assets", "default language \"en\""],
    );

    put(
        &base,
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['strings']",
    );
    put(&base, "profile/strings.toml", "default_language = 'pt-BR'");
    put(&base, "strings/en/ui.toml", "ui.ok = 'Continue'");
    success(&mut build(&base, &root));
    success(dated(&mut compose(&root, 2, &[BASE])));

    descriptor(
        &overlay,
        "overlay",
        "overlays = ['base']\nremove = ['strings/pt-br/ui.csstr']",
    );
    success(&mut build(&overlay, &root));
    failed(
        dated(&mut compose(&root, 3, &[BASE, OVERLAY])),
        &[
            "no strings assets",
            "default language \"pt-br\"",
            "strings.default_language",
        ],
    );
}

#[test]
fn world_weather_builds_as_a_server_profile_asset() {
    use cs_profile::engine::environment::WORLD_WEATHER_FILE;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(
        &input,
        WORLD_WEATHER_FILE,
        "[weather]\ninterval = [12, 24]\npresets = [{id = 5, weight = 1, intensity = [6, 7]}]",
    );
    let hash = success(&mut build(&input, &root)).trim().parse().unwrap();
    let store = BlobStore::new(&root, Limits::default());
    let manifest = PackageManifest::read(&store, hash).unwrap();
    let weather = manifest
        .assets()
        .iter()
        .find(|asset| asset.id.as_str() == WORLD_WEATHER_FILE)
        .unwrap();
    assert_eq!((weather.kind, weather.role), (AssetKind::Profile, Role::Server));
    success(dated(&mut compose(&root, 1, &[BASE])));
}

#[test]
fn t_itm_03_build_loads_structured_profile_options() {
    // cs-pack checks a profile as the runtime loads it (ItemProfile), so structured item and looks options build.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let input = dir.path().join("input");
    base(&input, ITEMS_TOML);
    put(
        &input,
        "profile/profile.toml",
        format!("{PROFILE}values = [\"looks\"]\n"),
    );
    put(
        &input,
        "profile/looks.toml",
        "[[wear_overlays]]\nat_most = 0.5\ntexture = 'textures/wear.ktx2'\n",
    );
    success(&mut build(&input, &root));
}

#[test] // T-ZON-12/T-ZON-13: check prebuilt server-zone blobs as part of release composition.
fn t_zon_12_release_rechecks_server_zone_bytes_and_role() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = BlobStore::new(root, Limits::default());
    let minimal = b"format = 1\nstart = { position = [4, 0, 4], heading = 0 }\n";
    let dangling = [
        minimal.as_slice(),
        b"[[warp]]\nid=1\nto_zone=2\nto_position=[0,0,0]\n",
    ]
    .concat();
    for (kind, role, bytes, expected) in [
        (
            AssetKind::Zone,
            Role::Server,
            b"CSBZ".as_slice(),
            "TOML parse error",
        ),
        (
            AssetKind::Zone,
            Role::Both,
            minimal.as_slice(),
            "requires role server",
        ),
        (
            AssetKind::Raw,
            Role::Server,
            minimal.as_slice(),
            "expected kind zone",
        ),
        (
            AssetKind::Zone,
            Role::Server,
            dangling.as_slice(),
            "warp[0].to_zone: missing key 2",
        ),
    ] {
        let mut builder = PackageBuilder::new(&store, "zone".parse().unwrap(), VERSION.parse().unwrap());
        builder
            .add_asset(PackageAsset {
                id: "zones/test.cszsrv".parse().unwrap(),
                kind,
                format: 1,
                role,
                bytes,
                already_compressed: false,
            })
            .unwrap();
        let (_, hash) = builder.build().unwrap();
        put(root, "packages/zone/1.0.0.manifest", format!("{hash}\n"));
        failed(
            dated(&mut compose(root, 1, &["zone@1.0.0"])),
            &["zones/test.cszsrv", expected],
        );
    }
}

#[test]
fn t_svd_02_build_checks_npc_tables_and_assigns_their_roles() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&input, "base", "");
    put(
        &input,
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
    );
    put(
        &input,
        "zones/test.cszone",
        include_bytes!("../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone"),
    );
    put(
        &input,
        "tables/zones.toml",
        "[[row]]\nid = 4\nname = 'zone.name'\nlabel = 'zone.label'\nzone = 'zones/test.cszone'\nenvironment = 'zones/test.csenv'\n",
    );
    put(&input, "tables/npc_templates.toml", "[[row]]\nid = 1\n");
    put(
        &input,
        "tables/npc_combat.csv",
        "id,flags,aggression\n1,object,peaceful\n",
    );
    put(
        &input,
        "tables/respawn_points.csv",
        "id,zone,nation,area\n1,4,0,0;0;8;8\n",
    );
    put(
        &input,
        "tables/levels.toml",
        "[[row]]\nlevel = 1\nexperience = 15\n",
    );
    success(&mut build(&input, &root));

    let entries = inspect(&root, ["--package", BASE]);
    for (name, role) in [
        ("npc_templates", Role::Both),
        ("npc_combat", Role::Server),
        ("respawn_points", Role::Server),
        ("levels", Role::Both),
    ] {
        let id = format!("tables/{name}.cstbl");
        assert_eq!(
            entries.iter().find(|entry| entry.id.as_str() == id).unwrap().role,
            role
        );
    }

    for (bad, message) in [
        (
            "id,flags\n1,object\n",
            "column aggression: object requires peaceful aggression",
        ),
        (
            "id,money_min\n1,2\n",
            "column money_min: money_min exceeds money_max",
        ),
    ] {
        put(&input, "tables/npc_combat.csv", bad);
        failed(
            &mut build(&input, &root),
            &["tables/npc_combat.csv", "row key 1", message],
        );
    }
    fs::remove_file(input.join("tables/npc_combat.csv")).unwrap();
    failed(
        &mut build(&input, &root),
        &[
            "tables/npc_templates.toml",
            "row key 1",
            "column id",
            "no matching npc_combat row",
        ],
    );
    put(&input, "tables/npc_combat.csv", "id\n1\n");

    put(
        &input,
        "tables/levels.toml",
        "[[row]]\nlevel = 2\nexperience = 15\n",
    );
    failed(
        &mut build(&input, &root),
        &["tables/levels.toml", "row key 2", "column level"],
    );
    put(
        &input,
        "tables/levels.toml",
        "[[row]]\nlevel = 1\nexperience = 15\n",
    );

    put(
        &input,
        "tables/respawn_points.csv",
        "id,zone,nation,area\n1,4,0,0;0;8;8\n2,4,0,0;0;8;8\n",
    );
    failed(
        &mut build(&input, &root),
        &["tables/respawn_points.csv:3:", "nation", "duplicate unique set"],
    );
}

#[test]
fn t_svd_03_build_resolves_server_zone_spawn_templates() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&input, "base", "");
    put(
        &input,
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
    );
    put(&input, "tables/npc_templates.toml", "[[row]]\nid = 1\n");
    put(&input, "tables/npc_combat.csv", "id\n1\n");

    let zone = "zones/test.cszsrv";
    let source = |id| {
        format!(
            "format = 1\nstart = {{ position = [4, 0, 4], heading = 0 }}\n[[spawn]]\ntemplate = {id}\nposition = [4, 0, 4]\n"
        )
    };
    put(&input, zone, source(1));
    success(&mut build(&input, &root));
    put(&input, zone, source(2));
    failed(
        &mut build(&input, &root),
        &[zone, "spawn[0].template: missing key 2"],
    );

    fs::remove_file(input.join("tables/npc_templates.toml")).unwrap();
    fs::remove_file(input.join("tables/npc_combat.csv")).unwrap();
    failed(
        &mut build(&input, &root),
        &[zone, "spawn[0].template: missing key 2"],
    );
}

const WAR_PROFILE: &str = "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n";

fn put_war_profile(folder: &Path) {
    put(
        folder,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = ['war']\n"),
    );
    put(
        folder,
        "profile/war.toml",
        "[[war]]\nid = 7\nname = 'war.example'\nzones = [10]\n",
    );
}

#[test]
fn t_bls_030_war_002_build_checks_war_table_references() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&input, "base", "");
    put_war_profile(&input);
    put(&input, "tables/npc_templates.toml", "[[row]]\nid = 3\n");
    put(&input, "tables/npc_combat.csv", "id\n3\n");
    put(
        &input,
        "zones/test.cszone",
        include_bytes!("../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone"),
    );
    put(
        &input,
        "tables/zones.csv",
        "id,name,label,zone,environment\n10,zone.first,zone.first_label,zones/test.cszone,zones/test.csenv\n11,zone.second,zone.second_label,zones/test.cszone,zones/test.csenv\n",
    );

    for (file, columns) in [
        ("tables/war_waves.toml", "at = 0\ntemplate = 3\nx = 0\nz = 0\n"),
        ("tables/war_objectives.toml", "index = 0\nkind = 'flag'\n"),
    ] {
        for (war, zone, column, message) in [
            (8, 10, "war", "unknown war 8"),
            (7, 11, "zone", "zone 11 does not belong to war 7"),
        ] {
            put(
                &input,
                file,
                format!("[[row]]\nid = 42\nwar = {war}\nzone = {zone}\n{columns}"),
            );
            failed(
                &mut build(&input, &root),
                &[&format!("{file}: row key 42, column {column:?}: {message}")],
            );
        }
        put(
            &input,
            file,
            format!("[[row]]\nid = 42\nwar = 7\nzone = 10\n{columns}"),
        );
    }
    success(&mut build(&input, &root));
}

#[test]
fn t_bls_030_build_checks_visible_dependency_wars_and_defers_missing_definitions() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&profile, "base", "");
    put_war_profile(&profile);
    descriptor(&input, "waves", "[depends]\nbase = '^1.0'\n");

    let file = "tables/war_waves.toml";
    let row = "[[row]]\nid = 42\nwar = 7\nat = 0\ntemplate = 3\nx = 0\nz = 0\n";
    let build_waves = || {
        let mut command = build(&input, &root);
        command.arg("--profile").arg(&profile);
        command
    };
    put(&input, file, row);
    success(&mut build_waves());

    put(&input, file, format!("{row}zone = 11\n"));
    failed(
        &mut build_waves(),
        &["tables/war_waves.toml: row key 42, column \"zone\": zone 11 does not belong to war 7"],
    );
    put(&input, file, row.replace("war = 7", "war = 8"));
    failed(
        &mut build_waves(),
        &["tables/war_waves.toml: row key 42, column \"war\": unknown war 8"],
    );

    put(&profile, "profile/profile.toml", WAR_PROFILE);
    fs::remove_file(profile.join("profile/war.toml")).unwrap();
    put(&profile, "tables/npc_templates.toml", "[[row]]\nid = 3\n");
    put(&profile, "tables/npc_combat.csv", "id\n3\n");
    success(&mut build(&profile, &root));
    success(&mut build_waves());
    failed(
        dated(&mut compose(&root, 1, &[BASE, "waves@1.0.0"])),
        &["tables/war_waves.cstbl", "unknown war 8"],
    );
}

/// A valid `[[room_event]]` in zone 11 (war 7 holds zone 10), with a boss and a scored NPC of template 3.
const ROOM_EVENT: &str = "[[room_event]]\nid = 9\nname = 'event.play'\nzone = 11\nstyle = 'teams'\nnations = [1, 2]\n\
    brackets = [[1, 10], [11, 20]]\ndecide = ['boss', 'score']\nteam_min = 2\nteam_max = 4\nboss = [3]\n\
    npc_score = [{ template = 3, score = 1 }]\nnotices = { won = 'room.won' }\n";

#[test] // ROM-042, ROM-004, Q-2696: build refuses event rooms with unknown references, bad teams or stages, or a war's zone.
fn rom_042_build_refuses_bad_room_events() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    descriptor(&input, "base", "");
    put(
        &input,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = ['war', 'room_events']\n"),
    );
    put(
        &input,
        "profile/war.toml",
        "[[war]]\nid = 7\nname = 'war.example'\nzones = [10]\n",
    );
    put(&input, "tables/npc_templates.toml", "[[row]]\nid = 3\n");
    put(&input, "tables/npc_combat.csv", "id\n3\n");
    put(
        &input,
        "zones/test.cszone",
        include_bytes!("../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone"),
    );
    put(
        &input,
        "tables/zones.csv",
        "id,name,label,zone,environment\n10,zone.first,zone.first_label,zones/test.cszone,zones/test.csenv\n11,zone.second,zone.second_label,zones/test.cszone,zones/test.csenv\n",
    );
    let file = "profile/room_events.toml";
    put(&input, file, ROOM_EVENT);
    success(&mut build(&input, &root));

    for (from, to, message) in [
        ("zone = 11", "zone = 12", "room_event.0.zone: unknown zone 12"),
        (
            "boss = [3]",
            "boss = [4]",
            "room_event.0.boss.0: unknown NPC template 4",
        ),
        (
            "template = 3",
            "template = 5",
            "room_event.0.npc_score.0.template: unknown NPC template 5",
        ),
        (
            "won = 'room.won'",
            "victory = 'room.won'",
            "unknown field `victory`",
        ),
        (
            "[11, 20]",
            "[10, 20]",
            "room_event.0.brackets.1`: brackets overlap",
        ),
        (
            "nations = [1, 2]",
            "nations = [1]",
            "room_event.0.nations`: a `teams` event needs exactly two nations",
        ),
        (
            "team_min = 2",
            "team_min = 5",
            "room_event.0.team_min`: team_min 5 is above team_max 4",
        ),
        (
            "boss = [3]",
            "boss = []",
            "room_event.0.boss`: `boss` in `decide` needs at least one boss template",
        ),
        (
            "zone = 11",
            "zone = 10",
            "room_event.0.zone`: zone 10 is named by war 7",
        ),
        (
            "notices =",
            "stages = [{ spawn = 5 }]\nnotices =",
            "room_event.0.stages.0`: a stage needs one of `after`, `cleared` and `team_kills`",
        ),
    ] {
        put(&input, file, ROOM_EVENT.replace(from, to));
        failed(&mut build(&input, &root), &[file, message]);
    }
}

#[test] // NQS-020: build validates event bytes, role and zone asset references.
fn nqs_020_build_validates_event_sets() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    let zone = "zones/test.cszsrv";
    let events = cs_formats::events::GLOBAL_ID;
    descriptor(&input, "base", "");
    put(
        &input,
        zone,
        format!("format = 1\nstart = {{ position = [0, 0, 0], heading = 0 }}\nevents = '{events}'\n"),
    );
    failed(
        &mut build(&input, &root),
        &[zone, "events: missing asset", events],
    );

    put(&input, events, "format = 1\n[[event]]\nid = 1\n");
    success(&mut build(&input, &root));

    descriptor(&input, "base", "[roles]\nclient = ['events/**']\n");
    failed(&mut build(&input, &root), &[events, "requires role server"]);

    descriptor(&input, "base", "");
    put(&input, events, "format = 1\n[[event");
    failed(&mut build(&input, &root), &[events, "invalid event TOML"]);
}

#[test] // NQS-020: resolve event-set references across composed packages.
fn nqs_020_compose_resolves_zone_event_sets() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    let events = "events/test.csevt";
    descriptor(
        &input,
        "base",
        "depends = [{ name = 'event-sets', requirement = '^1' }]\n",
    );
    put(
        &input,
        "zones/test.cszsrv",
        format!("format = 1\nstart = {{ position = [0, 0, 0], heading = 0 }}\nevents = '{events}'\n"),
    );
    success(&mut build(&input, &root));

    let store = BlobStore::new(&root, Limits::default());
    for (kind, expected) in [
        (None, Some("missing asset")),
        (Some(AssetKind::Raw), Some("expected kind events")),
        (Some(AssetKind::Events), None),
    ] {
        let mut builder =
            PackageBuilder::new(&store, "event-sets".parse().unwrap(), VERSION.parse().unwrap());
        if let Some(kind) = kind {
            builder
                .add_asset(PackageAsset {
                    id: events.parse().unwrap(),
                    kind,
                    format: 1,
                    role: Role::Server,
                    bytes: b"format = 1\nevent = []\n",
                    already_compressed: false,
                })
                .unwrap();
        }
        let (_, hash) = builder.build().unwrap();
        put(&root, "packages/event-sets/1.0.0.manifest", format!("{hash}\n"));
        let mut command = compose(&root, 1, &[BASE, "event-sets@1.0.0"]);
        if let Some(expected) = expected {
            failed(
                dated(&mut command),
                &["zones/test.cszsrv: events", expected, events],
            );
        } else {
            success(dated(&mut command));
        }
    }
}

#[test]
fn t_war_07_build_round_trips_switch_state_and_rejects_conflicts() {
    use cs_formats::zone_server::ZoneServer;

    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let root = dir.path().join("store");
    let zone = "zones/test.cszsrv";
    descriptor(&input, "base", "");
    let source = "\
format = 1
start = { position = [0, 0, 0], heading = 0 }
[[switch]]
object = 1
gate = 3
kind = 'lever'
nation = 0
open = true
[[switch]]
object = 2
gate = 3
kind = 'flag'
nation = 0
";
    put(&input, zone, source);
    failed(
        &mut build(&input, &root),
        &[zone, "switch[1].open", "conflicting initial state for gate 3"],
    );

    let agreement = format!("{source}open = true\n");
    put(&input, zone, &agreement);
    let hash = success(&mut build(&input, &root)).trim().parse().unwrap();
    let store = BlobStore::new(&root, Limits::default());
    let manifest = PackageManifest::read(&store, hash).unwrap();
    let entry = manifest
        .assets()
        .iter()
        .find(|entry| entry.id.as_str() == zone)
        .unwrap();
    assert_eq!(entry.format, 1);
    let packed = store.read_asset(entry).unwrap();
    let packed = ZoneServer::from_slice(&packed).unwrap();
    assert_eq!(packed, ZoneServer::from_slice(agreement.as_bytes()).unwrap());
    assert!(packed.switches.iter().all(|switch| switch.open));

    // Both omitted values agree on the format-1 default.
    put(&input, zone, source.replace("open = true\n", ""));
    let legacy_root = dir.path().join("legacy-store");
    success(&mut build(&input, &legacy_root));
}
