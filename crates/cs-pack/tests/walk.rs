#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::{fs, path::Path, process::Command};

use cs_formats::walk::{self, Flags, WalkGrid};
use cs_pack_core::{AssetKind, BlobStore, Limits, PackageAsset, PackageBuilder, PackageManifest, Role};

const WALK_KEYS: &str = "origin = [10, 20]\ncell = 2\nz_high_closed = true\n";

fn recipe_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for dir in ["zones", "source"] {
        fs::create_dir(folder.path().join(dir)).unwrap();
    }
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-recipe'\nversion = '1.0.0'\n",
    )
    .unwrap();
    folder
}

fn png(width: u32, height: u32, colour: png::ColorType, depth: png::BitDepth, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(colour);
    encoder.set_depth(depth);
    if colour == png::ColorType::Indexed {
        encoder.set_palette(vec![0, 0, 0]);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn t_svd_04_png_is_deterministic_row_major_and_server_role() {
    let folder = recipe_folder();
    let source = folder.path();
    fs::write(
        source.join("zones/arena.walk.toml"),
        format!("{WALK_KEYS}image = 'source/mask.png'"),
    )
    .unwrap();
    fs::write(
        source.join("source/mask.png"),
        png(
            3,
            2,
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            &[0, 9, 255, 2, 0, 0],
        ),
    )
    .unwrap();
    fs::write(
        source.join("zones/arena.cszsrv"),
        "format = 1\nwalk_grid = 'zones/arena.cswalk'\nstart = { position = [11, 0, 21], heading = 0 }\n",
    )
    .unwrap();

    let build = |out: &Path| {
        let result = build_folder(source, out);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let store = BlobStore::new(out, Limits::default());
        let hash = fs::read_to_string(out.join("packages/walk-recipe/1.0.0.manifest"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let manifest = PackageManifest::read(&store, hash).unwrap();
        assert_eq!(manifest.assets().len(), 2);
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == "zones/arena.cswalk")
            .unwrap();
        assert_eq!(
            (entry.kind, entry.format, entry.role),
            (AssetKind::Zone, 1, Role::Server)
        );
        store.read_asset(entry).unwrap()
    };
    let out_a = tempfile::tempdir().unwrap();
    let out_b = tempfile::tempdir().unwrap();
    let data = build(out_a.path());
    assert_eq!(data, build(out_b.path()));
    let grid = WalkGrid::from_slice(&data).unwrap();
    assert_eq!(grid.header.origin, [10.0, 20.0]);
    assert_eq!(grid.header.cell_size, 2.0);
    assert_eq!((grid.header.columns, grid.header.rows), (3, 2));
    assert!(grid.header.flags.z_high_closed);
    assert_eq!(grid.cells, [0, 1, 1, 1, 0, 0]);
    assert_eq!(grid.cell_value([0, 1]), Some(1));
    assert_eq!(grid.cell_value([1, 1]), Some(0));
    assert!(grid.is_walkable([13.0, 22.0]));
    assert!(!grid.is_walkable([13.0, 23.0]));

    let out = out_a.path().to_str().unwrap();
    let released = cs_pack(&[
        "release",
        "--out",
        out,
        "--realm",
        "test-realm",
        "--channel",
        "live",
        "--number",
        "1",
        "--created",
        "2026-01-01T00:00:00Z",
        "--package",
        "walk-recipe@1.0.0",
    ]);
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    for selector in [["--package", "walk-recipe@1.0.0"], ["--release", "live"]] {
        let inspected = cs_pack(&["inspect", out, selector[0], selector[1]]);
        assert!(
            inspected.status.success(),
            "{}",
            String::from_utf8_lossy(&inspected.stderr)
        );
        assert!(String::from_utf8_lossy(&inspected.stdout).contains("zones/arena.cswalk\tzone\t1\tserver\t"));
    }

    fs::write(
        source.join("package.toml"),
        "name='walk-recipe'\nversion='1.0.0'\n[roles]\nboth=['zones/*.cswalk']\n",
    )
    .unwrap();
    let error = recipe_error(source, out_b.path());
    assert!(
        error.contains(".cswalk requires role server (found both)"),
        "{error}"
    );
}

#[test]
fn walk_recipe_reports_file_and_invalid_keys() {
    let folder = recipe_folder();
    let out = tempfile::tempdir().unwrap();
    let path = folder.path().join("zones/arena.walk.toml");
    let image = "image = 'source/mask.png'\n";
    for (recipe, keys) in [
        (WALK_KEYS.to_owned(), &["image", "generate"][..]),
        (
            format!("{WALK_KEYS}{image}generate = true"),
            &["image", "generate"],
        ),
        (format!("{WALK_KEYS}generate = false"), &["generate"]),
        (format!("{WALK_KEYS}generate = 'true'"), &["generate"]),
        (format!("{WALK_KEYS}{image}extra = 1"), &["extra"]),
        (format!("{WALK_KEYS}image = '../mask.png'"), &["image"]),
        (
            format!("{WALK_KEYS}image = 'source/missing.png'"),
            &["image", "source/missing.png"],
        ),
        (format!("{WALK_KEYS}image = 'source/mask.tga'"), &["image"]),
        (format!("{WALK_KEYS}image = 42"), &["image"]),
        (
            format!("{WALK_KEYS}generate = true"),
            &["generate", "zones/arena.cszone"],
        ),
        (format!("cell = 2\nz_high_closed = true\n{image}"), &["origin"]),
        (
            format!("origin = [10,20]\nz_high_closed = true\n{image}"),
            &["cell"],
        ),
        (format!("origin = [10,20]\ncell = 2\n{image}"), &["z_high_closed"]),
        (
            format!("{}{image}", WALK_KEYS.replace("[10, 20]", "[10]")),
            &["origin"],
        ),
        (
            format!("{}{image}", WALK_KEYS.replace("[10, 20]", "[nan, 20]")),
            &["origin"],
        ),
        (
            format!("{}{image}", WALK_KEYS.replace("cell = 2", "cell = '2'")),
            &["cell"],
        ),
        (
            format!("{}{image}", WALK_KEYS.replace("cell = 2", "cell = 0")),
            &["cell"],
        ),
        (
            format!("{}{image}", WALK_KEYS.replace("true", "1")),
            &["z_high_closed"],
        ),
    ] {
        fs::write(&path, recipe).unwrap();
        let error = recipe_error(folder.path(), out.path());
        for key in keys {
            assert!(error.contains(key), "{error}");
        }
    }
}

#[test]
fn walk_recipe_rejects_non_greyscale_pngs_and_bad_sizes() {
    use png::{BitDepth::*, ColorType::*};
    let folder = recipe_folder();
    let out = tempfile::tempdir().unwrap();
    let source = folder.path();
    let image = source.join("source/mask.png");
    fs::write(
        source.join("zones/arena.walk.toml"),
        format!("{WALK_KEYS}image = 'source/mask.png'"),
    )
    .unwrap();

    let mut transparent = Vec::new();
    let mut encoder = png::Encoder::new(&mut transparent, 1, 1);
    encoder.set_color(Grayscale);
    encoder.set_trns(vec![0, 0]);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    for data in [
        png(1, 1, Rgb, Eight, &[0, 0, 0]),
        png(1, 1, Indexed, Eight, &[0]),
        png(1, 1, GrayscaleAlpha, Eight, &[0, 255]),
        png(1, 1, Grayscale, Sixteen, &[0, 0]),
        png(1, 1, Grayscale, Four, &[0]),
        transparent,
    ] {
        fs::write(&image, data).unwrap();
        let error = recipe_error(source, out.path());
        assert!(
            error.contains("image") && error.contains("8-bit greyscale PNG without alpha"),
            "{error}"
        );
    }

    fs::write(&image, png(8193, 1, Grayscale, Eight, &[0; 8193])).unwrap();
    let error = recipe_error(source, out.path());
    assert!(
        error.contains("image") && error.contains("grid dimensions 8193x1"),
        "{error}"
    );
    let mut data = png(1, 1, Grayscale, Eight, &[1]);
    data.truncate(data.len() - 15);
    fs::write(&image, data).unwrap();
    assert!(recipe_error(source, out.path()).contains("image"));
}

fn recipe_error(source: &Path, out: &Path) -> String {
    let result = build_folder(source, out);
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(error.contains("zones/arena.walk.toml"), "{error}");
    error
}

fn sample_walk_bytes() -> Vec<u8> {
    WalkGrid::new(
        [0.0, 0.0],
        2.0,
        4,
        4,
        Flags { z_high_closed: true },
        vec![
            1, 1, 0, 0, // j = 0
            1, 0, 1, 0, // j = 1
            0, 1, 1, 1, // j = 2
            0, 0, 1, 1, // j = 3
        ],
    )
    .unwrap()
    .to_bytes()
    .unwrap()
}

fn cs_pack(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cs-pack"))
        .args(args)
        .output()
        .unwrap()
}

fn build_folder(folder: &Path, out: &Path) -> std::process::Output {
    cs_pack(&["build", folder.to_str().unwrap(), "--out", out.to_str().unwrap()])
}

#[test] // T-SVD-01: cs-pack build accepts a server-role .cswalk and refuses role both/client and invalid bytes.
fn t_svd_01_pack_build_accepts_server_and_refuses_other_roles_and_bad_files() {
    let folder = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let walk_bytes = sample_walk_bytes();

    fs::create_dir_all(folder.path().join("zones")).unwrap();
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-test'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::write(folder.path().join("zones/arena.cswalk"), &walk_bytes).unwrap();

    // Default role for .cswalk is server (ZON-022, SVD-020).
    let output = build_folder(folder.path(), out.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let store = BlobStore::new(out.path(), Limits::default());
    let hash = fs::read_to_string(out.path().join("packages/walk-test/1.0.0.manifest"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let manifest = PackageManifest::read(&store, hash).unwrap();
    let entry = manifest
        .assets()
        .iter()
        .find(|entry| entry.id.as_str() == "zones/arena.cswalk")
        .unwrap();
    assert_eq!(entry.kind, AssetKind::Zone);
    assert_eq!(entry.format, u32::from(walk::FORMAT_VERSION));
    assert_eq!(entry.role, Role::Server);
    let stored = store.read_asset(entry).unwrap();
    assert_eq!(stored, walk_bytes);
    let decoded = WalkGrid::from_slice(&stored).unwrap();
    assert!(decoded.is_walkable([1.0, 2.0]));
    assert!(!decoded.is_walkable([1.0, 0.0]));

    // Explicit role = server is accepted.
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-test'\nversion = '1.0.0'\n\n[roles]\nserver = ['zones/*.cswalk']\n",
    )
    .unwrap();
    let output = build_folder(folder.path(), out.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Role `both` is refused (T-SVD-01, SVD-020).
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-test'\nversion = '1.0.0'\n\n[roles]\nboth = ['zones/*.cswalk']\n",
    )
    .unwrap();
    let output = build_folder(folder.path(), out.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "role both should be refused");
    assert!(
        stderr.contains(".cswalk requires role server (found both)"),
        "{stderr}"
    );

    // Role `client` is also refused (SVD-020).
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-test'\nversion = '1.0.0'\n\n[roles]\nclient = ['zones/*.cswalk']\n",
    )
    .unwrap();
    let output = build_folder(folder.path(), out.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "role client should be refused");
    assert!(
        stderr.contains(".cswalk requires role server (found client)"),
        "{stderr}"
    );

    // Invalid .cswalk payload is refused even with role server.
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-test'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let mut bad_bytes = walk_bytes.clone();
    // Corrupt last non-padding byte or truncate file.
    bad_bytes.truncate(20);
    fs::write(folder.path().join("zones/arena.cswalk"), &bad_bytes).unwrap();
    let output = build_folder(folder.path(), out.path());
    assert!(!output.status.success(), "truncated .cswalk should fail");

    // Wrong CSB magic (zone header in a .cswalk file) is refused.
    fs::write(
        folder.path().join("zones/arena.cswalk"),
        b"CSBZ\x01\x00\x00\x00\x00\x00\x00\x00",
    )
    .unwrap();
    let output = build_folder(folder.path(), out.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "wrong magic should fail");
    assert!(stderr.contains("CSBW"), "{stderr}");
}

#[test] // T-SVD-01 & SVD-022: .cszsrv naming a .cswalk builds cleanly and Resolver reads it by AssetId.
fn t_svd_01_folder_load_and_release_checks() {
    let folder = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let walk_bytes = sample_walk_bytes();

    fs::create_dir_all(folder.path().join("zones")).unwrap();
    fs::write(
        folder.path().join("package.toml"),
        "name = 'walk-release'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::write(folder.path().join("zones/arena.cswalk"), &walk_bytes).unwrap();
    let server_path = folder.path().join("zones/arena.cszsrv");
    let write_server = |grid| {
        fs::write(
            &server_path,
            format!(
                "format = 1\nwalk_grid = '{grid}'\nstart = {{ position = [1.0, 0.0, 1.0], heading = 0.0 }}\n"
            ),
        )
        .unwrap();
    };
    for (grid, expected) in [
        ("zones/missing.cswalk", "missing asset zones/missing.cswalk"),
        ("zones/arena.cszsrv", "expected a .cswalk asset"),
    ] {
        write_server(grid);
        let output = build_folder(folder.path(), out.path());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains("zones/arena.cszsrv: walk_grid") && stderr.contains(expected),
            "{stderr}"
        );
    }
    write_server("zones/arena.cswalk");

    // Load directly through the folder loader / Resolver and read the walk grid by AssetId.
    let supported = cs_pack_core::SupportedFormats::from_admitted(
        cs_formats::admitted::ADMITTED
            .iter()
            .map(|entry| (entry.kind, entry.oldest, entry.current)),
    )
    .unwrap();
    let resolver = cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported).unwrap();
    let id = "zones/arena.cswalk".parse().unwrap();
    let asset = resolver.get(&id).unwrap();
    assert_eq!(asset.entry().kind, AssetKind::Zone);
    assert_eq!(asset.entry().role, Role::Server);
    let grid = WalkGrid::from_slice(&resolver.read(&id).unwrap()).unwrap();
    assert_eq!(grid.to_bytes().unwrap(), walk_bytes);

    // Build and compose a valid release.
    let built = build_folder(folder.path(), out.path());
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let composed = cs_pack(&[
        "release",
        "--out",
        out.path().to_str().unwrap(),
        "--realm",
        "test-realm",
        "--channel",
        "live",
        "--number",
        "1",
        "--created",
        "2026-01-01T00:00:00Z",
        "--package",
        "walk-release@1.0.0",
    ]);
    assert!(
        composed.status.success(),
        "{}",
        String::from_utf8_lossy(&composed.stderr)
    );

    // Release composition rejects a .cswalk with role both, wrong kind, or invalid bytes.
    let store = BlobStore::new(out.path(), Limits::default());
    for (kind, role, bytes, expected) in [
        (
            AssetKind::Zone,
            Role::Both,
            walk_bytes.as_slice(),
            "requires role server",
        ),
        (
            AssetKind::Zone,
            Role::Client,
            walk_bytes.as_slice(),
            "requires role server",
        ),
        (
            AssetKind::Raw,
            Role::Server,
            walk_bytes.as_slice(),
            "expected kind zone",
        ),
        (
            AssetKind::Zone,
            Role::Server,
            b"not-a-walk-grid".as_slice(),
            "CSBW",
        ),
    ] {
        let mut builder = PackageBuilder::new(&store, "bad-walk".parse().unwrap(), "1.0.0".parse().unwrap());
        builder
            .add_asset(PackageAsset {
                id: "zones/bad.cswalk".parse().unwrap(),
                kind,
                format: 1,
                role,
                bytes,
                already_compressed: false,
            })
            .unwrap();
        let (_, hash) = builder.build().unwrap();
        let manifest_path = out.path().join("packages/bad-walk/1.0.0.manifest");
        fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
        fs::write(&manifest_path, format!("{hash}\n")).unwrap();

        let composed = cs_pack(&[
            "release",
            "--out",
            out.path().to_str().unwrap(),
            "--realm",
            "test-realm",
            "--channel",
            "live",
            "--number",
            "2",
            "--created",
            "2026-01-01T00:00:00Z",
            "--package",
            "bad-walk@1.0.0",
        ]);
        let stderr = String::from_utf8_lossy(&composed.stderr);
        assert!(!composed.status.success(), "expected failure for {expected}");
        assert!(
            stderr.contains("zones/bad.cswalk") && stderr.contains(expected),
            "{stderr}"
        );
    }
}
