#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::{fs, path::Path, process::Command};

use cs_formats::{
    gltf::{AccessorData, AccessorSpec, ElementType},
    shape,
    terrain::{self, LayerBlend},
    texture::{self, ColorSpace, Payload, PixelFormat},
    walk::WalkGrid,
    zone::{CellType, Face, GridLists, Header, Zone},
};
use cs_pack_core::{AssetKind, BlobHash, BlobStore, Limits, PackageManifest, Role};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

#[path = "../../cs-formats/fuzz/fuzz_targets/shape_seed.rs"]
mod shape_seed;

const TERRAIN: &str = r#"
samples_per_side = 33
cell_size = 1
layer_blend = "over"
tile_image = "source/tiles.png"
tile_textures = ["tile-a.ktx2", "tile-b.ktx2", ""]

[height]
image = "source/height.f32"
range = [-2, 2]

[colour_map]
image = "source/colour.png"
patches_per_record = 2

[light_map]
image = "source/light-map.png"
texels_per_cell = 1
used_texels = 1
"#;

fn fixture() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::write(
        folder.path().join("package.toml"),
        "name = 'world-test'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::create_dir(folder.path().join("source")).unwrap();
    let heights: Vec<_> = (-2f32).to_le_bytes().repeat(33 * 33);
    fs::write(folder.path().join("source/height.f32"), heights).unwrap();
    png(
        folder.path().join("source/tiles.png"),
        32,
        ExtendedColorType::Rgba8,
        &[0, 1, 11, 7].repeat(32 * 32),
    );
    let colour: Vec<_> = (0..8)
        .flat_map(|z| (0..8).flat_map(move |x| [x, z, 50, 255]))
        .collect();
    png(
        folder.path().join("source/colour.png"),
        8,
        ExtendedColorType::Rgba8,
        &colour,
    );
    png(
        folder.path().join("source/light-map.png"),
        32,
        ExtendedColorType::Rgba8,
        &[143, 92, 251, 137, 0, 0, 0, 192].repeat(32 * 16),
    );
    fs::create_dir(folder.path().join("terrain")).unwrap();
    fs::write(folder.path().join("terrain/hill.terrain.toml"), TERRAIN).unwrap();
    for id in ["tile-a.png", "tile-b.png"] {
        png(
            folder.path().join(id),
            4,
            ExtendedColorType::Rgba8,
            &[100, 200, 50, 128].repeat(16),
        );
    }
    folder
}

fn png(path: impl AsRef<Path>, side: u32, format: ExtendedColorType, bytes: &[u8]) {
    PngEncoder::new(fs::File::create(path).unwrap())
        .write_image(bytes, side, side, format)
        .unwrap();
}

fn build(folder: &Path, out: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cs-pack"))
        .arg("build")
        .arg(folder)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

struct Package {
    store: BlobStore,
    manifest: PackageManifest,
    hash: BlobHash,
}

impl Package {
    fn read(folder: &Path, out: &Path) -> Package {
        let output = build(folder, out);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let store = BlobStore::new(out, Limits::default());
        let hash = fs::read_to_string(out.join("packages/world-test/1.0.0.manifest"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let manifest = PackageManifest::read(&store, hash).unwrap();
        Package {
            store,
            manifest,
            hash,
        }
    }

    fn asset(&self, id: &str, kind: AssetKind) -> Vec<u8> {
        self.asset_with_role(id, kind, Role::Both)
    }

    fn asset_with_role(&self, id: &str, kind: AssetKind, role: Role) -> Vec<u8> {
        let entry = self
            .manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == id)
            .unwrap();
        assert_eq!(entry.kind, kind);
        assert_eq!(entry.role, role);
        self.store.read_asset(entry).unwrap()
    }
}

#[test]
fn t_svd_04_generated_walk_grid_is_deterministic_and_blocks_wall_and_ramp() {
    let folder = fixture();
    let source = folder.path();
    let heights: Vec<_> = (0..33)
        .flat_map(|_| (0_i32..33).flat_map(|x| (((x - 15).clamp(0, 3)) as f32).to_le_bytes()))
        .collect();
    fs::write(source.join("source/height.f32"), heights).unwrap();
    fs::write(
        source.join("terrain/hill.terrain.toml"),
        TERRAIN.replace("[-2, 2]", "[0, 3]"),
    )
    .unwrap();
    fs::create_dir(source.join("profile")).unwrap();
    fs::write(
        source.join("profile/profile.toml"),
        "name='demo'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['terrain','move']\n",
    )
    .unwrap();
    fs::write(
        source.join("profile/terrain.toml"),
        "edge_flat = 0.0\nedge_margin = 0.0",
    )
    .unwrap();
    fs::write(source.join("profile/move.toml"), "max_slope = 0.65").unwrap();
    // The walk and zone paths both sort before the terrain dependency.
    fs::create_dir(source.join("maps")).unwrap();
    let zone_recipe = source.join("maps/hill.zone.toml");
    fs::write(
        &zone_recipe,
        "terrain='terrain/hill.csterrain'\nray_top=16\n[[walls]]\npoints=[[12.25, 12.25], [12.25, 14.75]]\nfacing='left'",
    )
    .unwrap();
    fs::write(
        source.join("maps/hill.walk.toml"),
        "origin=[11, 11]\ncell=1\nz_high_closed=false\ngenerate=true",
    )
    .unwrap();
    let out_a = tempfile::tempdir().unwrap();
    let out_b = tempfile::tempdir().unwrap();
    let first = Package::read(source, out_a.path());
    let second = Package::read(source, out_b.path());
    let walk_bytes =
        |package: &Package| package.asset_with_role("maps/hill.cswalk", AssetKind::Zone, Role::Server);
    let data = walk_bytes(&first);
    assert_eq!(data, walk_bytes(&second));
    let grid = WalkGrid::from_slice(&data).unwrap();
    assert_eq!((grid.header.columns, grid.header.rows), (21, 21));
    for j in 0..21 {
        for i in 0..21 {
            let wall = i == 1 && (1..=3).contains(&j);
            let slope = (4..=6).contains(&i);
            assert_eq!(grid.is_cell_walkable([i, j]), !(wall || slope), "[{i}, {j}]");
        }
    }

    // Raising the profile limit above sin(45°) admits the ramp.
    fs::write(source.join("profile/move.toml"), "max_slope = 0.72").unwrap();
    let permissive = WalkGrid::from_slice(&walk_bytes(&Package::read(source, out_b.path()))).unwrap();
    assert!(permissive.is_cell_walkable([4, 5]));
    assert!(!permissive.is_cell_walkable([1, 1]));
    fs::write(source.join("profile/move.toml"), "max_slope = 0.65").unwrap();

    // Exercise the precompiled zone path, with a platform on the steep slope, an
    // overhead face, and a face whose projection meets a cell below ground.
    let mut zone = Zone::from_slice(&first.asset("maps/hill.cszone", AssetKind::Zone)).unwrap();
    for vertices in [
        [[15.125, 1., 16.125], [15.125, 1., 16.875], [15.875, 1., 16.875]],
        [[15.125, 1., 16.125], [15.875, 1., 16.875], [15.875, 1., 16.125]],
        [[14.125, 3., 11.125], [14.125, 3., 11.875], [14.875, 3., 11.875]],
        [[13.125, -1., 11.375], [13.125, -1., 12.875], [13.125, 1., 12.875]],
    ] {
        zone.faces.push(Face {
            vertices,
            wall: false,
            arrival: false,
        });
    }
    zone.grid.cell_types.fill(CellType::Normal);
    let lists: Vec<Vec<u32>> = (0..zone.header.cells_z)
        .flat_map(|b| (0..zone.header.cells_x).map(move |a| (a, b)))
        .flat_map(|(a, b)| (0..4).flat_map(move |j| (0..4).map(move |i| (4 * a + i, 4 * b + j))))
        .map(|(i, j)| {
            zone.faces
                .iter()
                .enumerate()
                .filter(|(_, face)| overlaps(face, i, j))
                .map(|(index, _)| index as u32)
                .collect()
        })
        .collect();
    zone.grid.lists =
        GridLists::from_lists(&zone.grid.cell_types, 4, lists.iter().map(Vec::as_slice)).unwrap();
    fs::remove_file(zone_recipe).unwrap();
    fs::write(source.join("maps/hill.cszone"), zone.to_bytes().unwrap()).unwrap();
    let added_faces = WalkGrid::from_slice(&walk_bytes(&Package::read(source, out_b.path()))).unwrap();
    assert!(
        added_faces.is_cell_walkable([4, 5]),
        "the platform is ground on the ramp"
    );
    assert!(
        added_faces.is_cell_walkable([3, 0]),
        "the overhead face is above headroom"
    );
    assert!(
        added_faces.is_cell_walkable([2, 0]),
        "the face stays below ground in this cell"
    );
    assert!(
        !added_faces.is_cell_walkable([2, 1]),
        "the face enters headroom in this cell"
    );

    fs::write(
        source.join("maps/hill.walk.toml"),
        "origin=[-1, 11]\ncell=1\nz_high_closed=false\ngenerate=true",
    )
    .unwrap();
    let outside = WalkGrid::from_slice(&walk_bytes(&Package::read(source, out_b.path()))).unwrap();
    assert!(!outside.is_cell_walkable([0, 0]));
    assert!(outside.is_cell_walkable([1, 0]));
}

#[test]
fn t_ter_07_terrain_sources_build_identically_in_both_modes() {
    let folder = fixture();
    let source = folder.path();
    for (recipe, blend) in [
        (TERRAIN.to_owned(), LayerBlend::Over),
        (
            TERRAIN
                .replace("\"over\"", "\"add\"")
                .replace("height.f32", "height.png"),
            LayerBlend::Add,
        ),
    ] {
        let mut endpoints = vec![u16::MAX; 33 * 33];
        endpoints[0] = 0;
        endpoints[1] = 32768;
        let samples: Vec<_> = endpoints.into_iter().flat_map(u16::to_ne_bytes).collect();
        if blend == LayerBlend::Add {
            fs::remove_file(source.join("source/height.f32")).unwrap();
            png(
                source.join("source/height.png"),
                33,
                ExtendedColorType::L16,
                &samples,
            );
            let tile: Vec<_> = [0u16, 1, 11, 7].into_iter().flat_map(u16::to_ne_bytes).collect();
            png(
                source.join("source/tiles.png"),
                32,
                ExtendedColorType::Rgba16,
                &tile.repeat(32 * 32),
            );
        }
        fs::write(source.join("terrain/hill.terrain.toml"), recipe).unwrap();
        let out_a = tempfile::tempdir().unwrap();
        let out_b = tempfile::tempdir().unwrap();
        let a = Package::read(source, out_a.path());
        let b = Package::read(source, out_b.path());
        assert_eq!(a.hash, b.hash);
        assert_eq!(a.manifest.assets().len(), 8);

        let data = a.asset("terrain/hill.csterrain", AssetKind::Terrain);
        assert_eq!(data, b.asset("terrain/hill.csterrain", AssetKind::Terrain));
        let compiled = terrain::read(&data).unwrap();
        assert_eq!(compiled.header.layer_blend, blend);
        assert_eq!(compiled.heights[0], -2.0);
        if blend == LayerBlend::Add {
            assert!((compiled.heights[1] - 2.0 / 65535.0).abs() < 1e-9);
            assert_eq!(compiled.heights[2], 2.0);
        }
        assert_eq!(compiled.cells[0].tiles, [0, 1]);
        assert_eq!(compiled.cells[0].orientations, [3, 7]);
        assert!(compiled.cells[0].colour_map_cell);
        assert_eq!(compiled.tiles.unwrap(), ["tile-a.ktx2", "tile-b.ktx2", ""]);

        let map = compiled.colour_map.unwrap();
        assert_eq!(map.records_per_side, 2);
        for (i, id) in map.records.iter().enumerate() {
            let bytes = a.asset(id, AssetKind::Texture);
            let tex = texture::read(&bytes).unwrap();
            assert_eq!((tex.info().width, tex.info().height), (4, 4));
            assert_eq!(tex.info().color_space, ColorSpace::Srgb);
            let pixels = zstd::bulk::decompress(tex.levels()[0].stored_bytes, 64).unwrap();
            assert_eq!(pixels[..4], [(i as u8 % 2) * 4, (i as u8 / 2) * 4, 50, 255]);
        }
        let light_map = compiled.light_map.unwrap();
        assert_eq!(light_map.texture, "terrain/hill.light-map.ktx2");
        let bytes = a.asset(&light_map.texture, AssetKind::Texture);
        let tex = texture::read(&bytes).unwrap();
        assert_eq!(tex.info().payload, Payload::Native(PixelFormat::Rgba8));
        assert_eq!(tex.info().color_space, ColorSpace::Srgb);
        assert!(!tex.info().premultiplied_alpha);
        assert_eq!(tex.levels().len(), 1);
        assert_eq!(
            zstd::bulk::decompress(tex.levels()[0].stored_bytes, 4096).unwrap(),
            [143, 92, 251, 137, 0, 0, 0, 192].repeat(32 * 16)
        );
    }
}

#[test]
fn terrain_rejects_out_of_range_raw_height_and_generated_texture_collision() {
    let folder = fixture();
    let out = tempfile::tempdir().unwrap();
    let mut heights = fs::read(folder.path().join("source/height.f32")).unwrap();
    heights[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    fs::write(folder.path().join("source/height.f32"), &heights).unwrap();
    let result = build(folder.path(), out.path());
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("hill.terrain.toml") && error.contains("height.range"),
        "{error}"
    );

    heights[..4].copy_from_slice(&0.0f32.to_le_bytes());
    fs::write(folder.path().join("source/height.f32"), heights).unwrap();
    png(
        folder.path().join("terrain/hill.colour-0-0.png"),
        4,
        ExtendedColorType::Rgba8,
        &[128; 64],
    );
    let result = build(folder.path(), out.path());
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("both produce asset terrain/hill.colour-0-0.ktx2"),
        "{error}"
    );
}

const ZONE: &str = r#"
terrain = "terrain/hill.csterrain"
ray_top = 16

[grid]
no_camera = [[1, 1]]

[[objects]]
shape = "shape.glb"
position = [12, 1, 11]
rotation = [0, 1, 0, 0]
scale = [2, 1, 1]
flags = { movable = true, part_collision = true }
event_id = 8
event_kind = 9
nation = 1
link_id = 10
link_state = 11

[[walls]]
points = [[1, 4], [15, 4], [16, 14]]
facing = "left"
arrival = true

[[walls]]
points = [[1, 8], [3, 12]]
facing = "right"

[[walls]]
points = [[-2, -2], [3, 13]]
facing = "left"

[[areas]]
geometry = { shape = "rectangle", min = [1, 2], max = [3, 4] }
action = "notice"
colour = 0xff0000ff
timing = [1, 2, 3]
text = "zone.hill.name"

[[areas]]
geometry = { shape = "circle", center = [8, 12], radius = 2 }
keep_effect = true

[[sound_sets]]
loops = [{ sound = "sound/stream.ogg", interval = 3 }, {}, {}, {}]
music = "music/hill.ogg"

[[sound_areas]]
min = [1, 1]
max = [15, 15]
set = 0

[[lights]]
position = [3, 5, 4]
diffuse = [1, 0.75, 0.25, 1]
range = 6
attenuation = [1, 0, 0.5]

[[flags]]
position = [4, 5, 6]
divisions = 3
static = true
speed = 2
amplitude = 0.125
width = 2
height = 1

[[birds]]
shape = "shape.glb"
pivot = [8, 10, 8]
radius = 4
speed = -3

[[object_effects]]
object = 0
effect = "effects/spark.csfx"
offset = [0, 1, 0]
"#;

#[test]
fn t_zon_13_zone_bakes_collision_and_lists_exact_projection_overlaps() {
    let folder = fixture();
    let mut builder = shape_seed::builder(false);
    let positions = builder
        .add_accessor(
            AccessorSpec::new(
                AccessorData::F32(vec![0., 0., 0., 4., 0., 0., 0., 0., 4., 4., 0., 4.]),
                ElementType::Vec3,
            )
            .vertex()
            .bounds(),
        )
        .unwrap();
    let doc = builder.document_mut();
    doc.nodes[0].translation = Some([-1., 2., -1.]);
    doc.nodes[4].translation = Some([1., 1., 0.]);
    doc.nodes[5].translation = Some([0., 0., 1.]);
    doc.meshes[1].primitives[0]
        .attributes
        .insert("POSITION".into(), positions);
    let shape = shape::finish_glb(builder).unwrap();
    fs::write(folder.path().join("shape.glb"), shape).unwrap();
    // Lexicographic order places the zone before its dependencies.
    fs::create_dir(folder.path().join("a")).unwrap();
    fs::write(folder.path().join("a/hill.zone.toml"), ZONE).unwrap();
    let out_a = tempfile::tempdir().unwrap();
    let out_b = tempfile::tempdir().unwrap();
    let first = Package::read(folder.path(), out_a.path());
    let second = Package::read(folder.path(), out_b.path());
    let data = first.asset("a/hill.cszone", AssetKind::Zone);
    assert_eq!(data, second.asset("a/hill.cszone", AssetKind::Zone));
    assert_eq!(first.hash, second.hash);

    let zone = Zone::from_slice(&data).unwrap();
    assert_eq!(zone.header.terrain, "terrain/hill.csterrain");
    assert_eq!(zone.header.map_max, [32.0, 32.0]);
    assert_eq!(zone.header.sub_cell_size, 4.0);
    assert_eq!(zone.header.sub_cells_per_cell, 4);
    assert_eq!(
        zone.grid.cell_types,
        [
            CellType::Normal,
            CellType::Normal,
            CellType::Absent,
            CellType::NoCamera
        ]
    );
    assert_eq!(zone.shapes, ["shape.glb"]);
    let object = &zone.objects[0];
    assert_eq!(object.home_cell, [0, 0]);
    assert!(object.flags.movable && object.flags.part_collision);
    assert_eq!(
        (
            object.event_id,
            object.event_kind,
            object.nation,
            object.link_id,
            object.link_state
        ),
        (8, 9, 1, 10, 11)
    );
    assert_eq!(zone.faces.len(), 12);
    assert_eq!(
        zone.faces[0].vertices,
        [[12., 4., 12.], [4., 4., 12.], [12., 4., 8.]]
    );
    assert_eq!(zone.faces[2].vertices[0], [14., 3., 11.]);
    assert_eq!(
        zone.faces[4].vertices,
        [[1., -16., 4.], [1., 16., 4.], [15., -16., 4.]]
    );
    assert!(zone.faces[4..].iter().all(|face| face.wall));
    assert!(zone.grid.lists.at(&zone.header, [0, 0]).unwrap().contains(&4));
    assert!(zone.grid.lists.at(&zone.header, [0, 1]).unwrap().contains(&4));
    // This wall only touches the first square at its corner (0, 4).
    assert!(zone.grid.lists.at(&zone.header, [0, 0]).unwrap().contains(&10));
    assert_lists(&zone.header, &zone.grid.lists, &zone.faces);
    let arrival = zone.arrival.unwrap();
    assert_eq!(arrival.faces.len(), 4);
    assert!(arrival.faces.iter().all(|face| face.wall && face.arrival));
    assert_lists(&zone.header, &arrival.lists, &arrival.faces);
    assert_eq!(zone.areas.len(), 2);
    assert!(zone.areas[1].keep_effect);
    assert_eq!(zone.sound_sets[0].loops[0].interval, 3.0);
    assert_eq!(zone.sound_areas[0].set, 0);
    assert_eq!(zone.lights[0].range, 6.0);
    assert!(zone.flags[0].is_static);
    assert_eq!(zone.birds[0].speed, -3.0);
    assert_eq!(zone.object_effects[0].offset, [0.0, 1.0, 0.0]);
}

fn assert_lists(header: &Header, lists: &GridLists, faces: &[Face]) {
    let k = u16::from(header.sub_cells_per_cell);
    for z in 0..header.cells_z * k {
        for x in 0..header.cells_x * k {
            let expected: Vec<_> = faces
                .iter()
                .enumerate()
                .filter(|(_, face)| overlaps(face, x, z))
                .map(|(i, _)| i as u32)
                .collect();
            assert_eq!(
                lists.at(header, [x, z]).unwrap_or(&[]),
                expected,
                "sub-cell [{x}, {z}]"
            );
        }
    }
}

// Separating-axis reference for the fixture's 4 m squares, including degenerate XZ projections.
fn overlaps(face: &Face, x: u16, z: u16) -> bool {
    let triangle = face.vertices.map(|[x, _, z]| [f64::from(x), f64::from(z)]);
    let (x, z) = (f64::from(x) * 4.0, f64::from(z) * 4.0);
    let square = [[x, z], [x + 4.0, z], [x, z + 4.0], [x + 4.0, z + 4.0]];
    let [a, b, c] = triangle;
    let axes = [[1., 0.], [0., 1.]]
        .into_iter()
        .chain([[a, b], [b, c], [c, a]].map(|[[ax, az], [bx, bz]]| [az - bz, bx - ax]));
    axes.into_iter().all(|[dx, dz]| {
        let bounds = |points: &[[f64; 2]]| {
            points
                .iter()
                .map(|[px, pz]| px * dx + pz * dz)
                .fold([f64::INFINITY, f64::NEG_INFINITY], |[min, max], p| {
                    [min.min(p), max.max(p)]
                })
        };
        let [t_min, t_max] = bounds(&triangle);
        let [s_min, s_max] = bounds(&square);
        t_min <= s_max && s_min <= t_max
    })
}

#[test]
fn cli_rejects_corrupt_compiled_terrain_and_zone() {
    for (id, magic) in [("corrupt.csterrain", b"CST"), ("corrupt.cszone", b"CSZ")] {
        let folder = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'world-test'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::write(folder.path().join(id), magic).unwrap();
        let result = build(folder.path(), out.path());
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(id) && error.contains("header"), "{error}");
        assert!(!out.path().join("packages/world-test/1.0.0.manifest").exists());
    }
}
