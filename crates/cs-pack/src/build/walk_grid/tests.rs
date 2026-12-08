//! SVD-023 in process: the walk grid build from its `*.walk.toml` source, without the cs-pack
//! binary (`tests/walk.rs` and `tests/world_authoring.rs` run the same sources through the CLI).

use std::{fs, path::Path};

use cs_formats::{
    terrain::{self, Cell, LayerBlend, NO_TILE, Terrain},
    walk::{self, WalkGrid},
};
use cs_pack_core::{AssetKind, Limits, Role};

use crate::{build::compile, progress::Progress};

const IMAGE_KEYS: &str = "origin = [10, 20]\ncell = 2\nz_high_closed = true\n";

fn put(root: &Path, id: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join(id);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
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

/// The compiled walk grid's bytes, after checking its manifest entry.
fn walk_grid(folder: &Path, id: &str) -> Vec<u8> {
    let package = compile(folder, None, &Limits::default(), &Progress::default()).unwrap();
    let asset = &package.assets[&id.parse().unwrap()];
    assert_eq!(
        (asset.kind, asset.format, asset.role),
        (AssetKind::Zone, u32::from(walk::FORMAT_VERSION), Role::Server)
    );
    asset.bytes.clone()
}

fn build_error(folder: &Path) -> String {
    match compile(folder, None, &Limits::default(), &Progress::default()) {
        Ok(_) => panic!("the build should fail"),
        Err(error) => error.to_string(),
    }
}

/// The image source: a 3 × 2 greyscale PNG becomes a 3 × 2 grid in row-major order.
fn image_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    put(root, "package.toml", "name = 'walk-unit'\nversion = '1.0.0'\n");
    put(
        root,
        "zones/arena.walk.toml",
        format!("{IMAGE_KEYS}image = 'source/mask.png'"),
    );
    put(
        root,
        "source/mask.png",
        png(
            3,
            2,
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            &[0, 9, 255, 2, 0, 0],
        ),
    );
    folder
}

#[test]
fn svd_023_image_source_compiles_a_server_grid_of_the_image_size() {
    let folder = image_folder();
    let root = folder.path();
    let data = walk_grid(root, "zones/arena.cswalk");
    assert_eq!(data, walk_grid(root, "zones/arena.cswalk"), "deterministic");
    let grid = WalkGrid::from_slice(&data).unwrap();
    assert_eq!(grid.header.origin, [10.0, 20.0]);
    assert_eq!(grid.header.cell_size, 2.0);
    assert_eq!((grid.header.columns, grid.header.rows), (3, 2));
    assert!(grid.header.flags.z_high_closed);
    // Image column = i, image row = j; 0 is blocked and any other value walkable.
    assert_eq!(grid.cells, [0, 1, 1, 1, 0, 0]);
    assert_eq!(grid.cell_value([2, 0]), Some(1));
    assert_eq!(grid.cell_value([0, 1]), Some(1));
    assert_eq!(grid.cell_value([1, 1]), Some(0));

    // The build consumes the PNG and the recipe: only the grid is an asset.
    let package = compile(root, None, &Limits::default(), &Progress::default()).unwrap();
    let ids: Vec<_> = package.assets.keys().map(|id| id.as_str()).collect();
    assert_eq!(ids, ["zones/arena.cswalk"]);

    put(
        root,
        "zones/arena.walk.toml",
        "origin = [-4.5, 0]\ncell = 0.25\nz_high_closed = false\nimage = 'source/mask.png'",
    );
    let grid = WalkGrid::from_slice(&walk_grid(root, "zones/arena.cswalk")).unwrap();
    assert_eq!((grid.header.origin, grid.header.cell_size), ([-4.5, 0.0], 0.25));
    assert!(!grid.header.flags.z_high_closed);

    // SVD-020: the build refuses a walk grid with another role.
    for role in ["both", "client"] {
        put(
            root,
            "package.toml",
            format!("name = 'walk-unit'\nversion = '1.0.0'\n[roles]\n{role} = ['zones/*.cswalk']\n"),
        );
        let error = build_error(root);
        assert!(
            error.contains(&format!(".cswalk requires role server (found {role})")),
            "{error}"
        );
    }
}

#[test]
fn svd_023_build_refuses_invalid_recipes_and_images() {
    let folder = image_folder();
    let root = folder.path();
    let image = "image = 'source/mask.png'\n";
    for (recipe, keys) in [
        (IMAGE_KEYS.to_owned(), &["exactly one of image and generate"][..]),
        (
            format!("{IMAGE_KEYS}{image}generate = true"),
            &["exactly one of image and generate"],
        ),
        (
            format!("{IMAGE_KEYS}generate = false"),
            &["generate must be true"],
        ),
        (
            format!("{IMAGE_KEYS}generate = 'true'"),
            &["generate must be true"],
        ),
        (
            format!("{IMAGE_KEYS}{image}extra = 1"),
            &["unknown key \"extra\""],
        ),
        (format!("{IMAGE_KEYS}image = '../mask.png'"), &["image"]),
        (format!("{IMAGE_KEYS}image = 'source/mask.tga'"), &[".png"]),
        (format!("{IMAGE_KEYS}image = 42"), &["image"]),
        (
            format!("{IMAGE_KEYS}image = 'source/missing.png'"),
            &["image", "source/missing.png"],
        ),
        (
            format!("{IMAGE_KEYS}generate = true"),
            &["generate", "zones/arena.cszone"],
        ),
        (
            format!("cell = 2\nz_high_closed = true\n{image}"),
            &["missing key \"origin\""],
        ),
        (
            format!("origin = [10, 20]\nz_high_closed = true\n{image}"),
            &["missing key \"cell\""],
        ),
        (
            format!("origin = [10, 20]\ncell = 2\n{image}"),
            &["missing key \"z_high_closed\""],
        ),
        (
            format!("{}{image}", IMAGE_KEYS.replace("[10, 20]", "[10]")),
            &["origin"],
        ),
        (
            format!("{}{image}", IMAGE_KEYS.replace("[10, 20]", "[nan, 20]")),
            &["origin must contain finite"],
        ),
        (
            format!("{}{image}", IMAGE_KEYS.replace("cell = 2", "cell = 0.125")),
            &["cell must be in"],
        ),
        (
            format!("{}{image}", IMAGE_KEYS.replace("cell = 2", "cell = 65")),
            &["cell must be in"],
        ),
        (
            format!("{}{image}", IMAGE_KEYS.replace("true", "1")),
            &["z_high_closed"],
        ),
    ] {
        put(root, "zones/arena.walk.toml", &recipe);
        let error = build_error(root);
        assert!(error.contains("zones/arena.walk.toml"), "{recipe}: {error}");
        for key in keys {
            assert!(error.contains(key), "{recipe}: {error}");
        }
    }

    // Only an 8-bit greyscale PNG without alpha is a walk mask, and its size must be a valid grid.
    use png::{BitDepth::*, ColorType::*};
    put(root, "zones/arena.walk.toml", format!("{IMAGE_KEYS}{image}"));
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
        put(root, "source/mask.png", data);
        let error = build_error(root);
        assert!(
            error.contains("image") && error.contains("8-bit greyscale PNG without alpha"),
            "{error}"
        );
    }
    put(
        root,
        "source/mask.png",
        png(8193, 1, Grayscale, Eight, &[0; 8193]),
    );
    let error = build_error(root);
    assert!(error.contains("grid dimensions 8193x1"), "{error}");
}

/// A 33 × 33 terrain of 1 m cells at the origin, flat at 0 for x ≤ 15, rising at 45° to 3 m at
/// x = 18 and flat beyond.
fn ramp_terrain() -> Vec<u8> {
    let heights = (0..33)
        .flat_map(|_| (0_i32..33).map(|x| (x - 15).clamp(0, 3) as f32))
        .collect();
    terrain::write(&Terrain {
        header: terrain::Header {
            samples_per_side: 33,
            cell_size: 1.0,
            origin: [0.0, 0.0],
            layer_blend: LayerBlend::Over,
            colour_map_double_inset: false,
        },
        heights,
        normals: None,
        cells: vec![
            Cell {
                tiles: [NO_TILE; 2],
                orientations: [0; 2],
                colour_map_cell: false,
            };
            32 * 32
        ],
        tiles: None,
        colour_map: None,
        light_map: None,
        water: None,
    })
    .unwrap()
}

#[test]
fn svd_023_generate_blocks_the_wall_and_cells_too_steep_to_climb() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    put(root, "package.toml", "name = 'walk-unit'\nversion = '1.0.0'\n");
    put(root, "terrain/hill.csterrain", ramp_terrain());
    put(
        root,
        "profile/profile.toml",
        "name='demo'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['terrain','move']\n",
    );
    put(root, "profile/terrain.toml", "edge_flat = 0.0\nedge_margin = 0.0");
    put(root, "profile/move.toml", "max_slope = 0.65");
    // A wall at x = 12.25 from z = 12.25 to 14.75 crosses cells i = 1, j = 1..=3.
    put(
        root,
        "maps/hill.zone.toml",
        "terrain='terrain/hill.csterrain'\nray_top=16\n[[walls]]\npoints=[[12.25, 12.25], [12.25, 14.75]]\nfacing='left'",
    );
    let recipe = "origin=[11, 11]\ncell=1\nz_high_closed=false\ngenerate=true";
    put(root, "maps/hill.walk.toml", recipe);

    let data = walk_grid(root, "maps/hill.cswalk");
    assert_eq!(data, walk_grid(root, "maps/hill.cswalk"), "deterministic");
    let grid = WalkGrid::from_slice(&data).unwrap();
    assert_eq!(grid.header.origin, [11.0, 11.0]);
    assert_eq!(grid.header.cell_size, 1.0);
    assert!(!grid.header.flags.z_high_closed);
    // The grid runs from the origin to the terrain's far edge at 32 m.
    assert_eq!((grid.header.columns, grid.header.rows), (21, 21));
    for j in 0..21 {
        for i in 0..21 {
            let wall = i == 1 && (1..=3).contains(&j);
            let slope = (4..=6).contains(&i);
            assert_eq!(grid.is_cell_walkable([i, j]), !(wall || slope), "[{i}, {j}]");
        }
    }

    // The slope rule follows the profile: a limit above sin(45°) admits the ramp, not the wall.
    put(root, "profile/move.toml", "max_slope = 0.72");
    let permissive = WalkGrid::from_slice(&walk_grid(root, "maps/hill.cswalk")).unwrap();
    assert!(permissive.is_cell_walkable([5, 5]));
    assert!(!permissive.is_cell_walkable([1, 2]));
    put(root, "profile/move.toml", "max_slope = 0.65");

    // A cell whose centre lies outside the terrain is blocked.
    put(
        root,
        "maps/hill.walk.toml",
        recipe.replace("[11, 11]", "[-1, 11]"),
    );
    let outside = WalkGrid::from_slice(&walk_grid(root, "maps/hill.cswalk")).unwrap();
    assert!(!outside.is_cell_walkable([0, 0]));
    assert!(outside.is_cell_walkable([1, 0]));
}
