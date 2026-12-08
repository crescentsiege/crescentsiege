//! ZON-110 and ZON-111 in process: the zone build from its TOML source, without the cs-pack
//! binary (`tests/world_authoring.rs` runs the same source through the CLI).

use std::{collections::BTreeMap, path::PathBuf};

use cs_formats::{
    gltf::{AccessorData, AccessorSpec, ElementType},
    shape,
    terrain::{self, LayerBlend},
    zone::{CellType, Face, GridLists, Header, Zone},
};
use cs_pack_core::{AssetId, AssetKind, Role};

use super::{Assets, Source};
use crate::{build::Input, kinds};

#[path = "../../../../cs-formats/fuzz/fuzz_targets/shape_seed.rs"]
mod shape_seed;

const SOURCE: &str = r#"
terrain = "terrain/flat.csterrain"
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
link_id = 10

[[walls]]
points = [[1, 4], [15, 4], [16, 14]]
facing = "left"
arrival = true

[[walls]]
points = [[1, 8], [3, 12]]
facing = "right"

[[areas]]
geometry = { shape = "circle", center = [8, 12], radius = 2 }
keep_effect = true

[[sound_sets]]
loops = [{ sound = "sound/stream.ogg", interval = 3 }, {}, {}, {}]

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

/// A 33 × 33 terrain of 1 m cells at the origin: 32 m on each side.
fn terrain() -> terrain::Header {
    terrain::Header {
        samples_per_side: 33,
        cell_size: 1.0,
        origin: [0.0, 0.0],
        layer_blend: LayerBlend::Over,
        colour_map_double_inset: false,
    }
}

/// The shape seed with a 4 m square collision mesh, as `t_zon_13` builds it.
fn shape() -> Vec<u8> {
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
    shape::finish_glb(builder).unwrap()
}

fn build(source: &str) -> Vec<u8> {
    let id: AssetId = "shape.glb".parse().unwrap();
    let inputs = BTreeMap::from([(
        id.clone(),
        Input {
            source: id.clone(),
            path: PathBuf::from("shape.glb"),
            kind: kinds::get(AssetKind::Mesh).unwrap(),
            role: Role::Both,
            table_source: None,
            texture_source: None,
            audio_source: None,
        },
    )]);
    let compiled = BTreeMap::from([(id, shape())]);
    let assets = Assets {
        inputs: &inputs,
        compiled: &compiled,
    };
    let source: Source = toml::from_str(source).unwrap();
    source.build(terrain(), assets, 1 << 20).unwrap()
}

/// Every face whose x-z projection overlaps the 4 m sub-cell square, by separating axes.
fn overlapping(faces: &[Face], x: u16, z: u16) -> Vec<u32> {
    let (x, z) = (f64::from(x) * 4.0, f64::from(z) * 4.0);
    let square = [[x, z], [x + 4.0, z], [x, z + 4.0], [x + 4.0, z + 4.0]];
    let overlaps = |face: &Face| {
        let triangle = face.vertices.map(|[x, _, z]| [f64::from(x), f64::from(z)]);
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
    };
    (0u32..)
        .zip(faces)
        .filter(|(_, face)| overlaps(face))
        .map(|(i, _)| i)
        .collect()
}

fn assert_lists(header: &Header, lists: &GridLists, faces: &[Face]) {
    let k = u16::from(header.sub_cells_per_cell);
    for z in 0..header.cells_z * k {
        for x in 0..header.cells_x * k {
            assert_eq!(
                lists.at(header, [x, z]).unwrap_or(&[]),
                overlapping(faces, x, z),
                "sub-cell [{x}, {z}]"
            );
        }
    }
}

#[test]
fn zon_110_zone_source_compiles_grid_defaults_objects_walls_and_records() {
    let zone = Zone::from_slice(&build(SOURCE)).unwrap();
    let header = &zone.header;
    assert_eq!(header.terrain, "terrain/flat.csterrain");
    // The grid defaults: 4 m sub-cells, 4 per main cell, covering the 32 m terrain.
    assert_eq!(
        (
            header.grid_origin,
            header.sub_cell_size,
            header.sub_cells_per_cell
        ),
        ([0.0, 0.0], 4.0, 4)
    );
    assert_eq!((header.cells_x, header.cells_z), (2, 2));
    assert_eq!(
        (header.map_min, header.map_max, header.ray_top),
        ([0.0, 0.0], [32.0, 32.0], 16.0)
    );

    assert_eq!(zone.shapes, ["shape.glb"]);
    let object = &zone.objects[0];
    assert_eq!(object.position, [12.0, 1.0, 11.0]);
    assert_eq!(object.scale, [2.0, 1.0, 1.0]);
    assert!(object.flags.movable && object.flags.part_collision);
    assert_eq!((object.event_id, object.link_id), (8, 10));

    // Walls: each segment is a vertical quad from −ray_top to +ray_top, two faces, turned to
    // its side; `arrival` also writes them to XFAC.
    let walls = &zone.faces[4..];
    assert_eq!(walls.len(), 6);
    assert!(walls.iter().all(|face| face.wall && !face.arrival));
    assert_eq!(
        walls[0].vertices,
        [[1., -16., 4.], [1., 16., 4.], [15., -16., 4.]]
    );
    assert_eq!(
        walls[1].vertices,
        [[15., -16., 4.], [1., 16., 4.], [15., 16., 4.]]
    );
    // Facing right keeps the winding.
    assert_eq!(
        walls[4].vertices,
        [[1., -16., 8.], [3., -16., 12.], [1., 16., 8.]]
    );
    let arrival = zone.arrival.as_ref().unwrap();
    assert_eq!(
        arrival.faces.iter().map(|face| face.vertices).collect::<Vec<_>>(),
        walls[..4].iter().map(|face| face.vertices).collect::<Vec<_>>()
    );
    assert!(arrival.faces.iter().all(|face| face.wall && face.arrival));

    assert!(zone.areas[0].keep_effect);
    assert_eq!(zone.sound_sets[0].loops[0].interval, 3.0);
    assert_eq!(zone.sound_areas[0].set, 0);
    assert_eq!(zone.lights[0].range, 6.0);
    assert!(zone.flags[0].is_static);
    assert_eq!(zone.flags[0].divisions, 3);
    assert_eq!(zone.birds[0].speed, -3.0);
    assert_eq!(zone.object_effects[0].offset, [0.0, 1.0, 0.0]);

    // Without an arrival wall the zone has no XFAC.
    let no_arrival = SOURCE.replace("arrival = true\n", "");
    let zone = Zone::from_slice(&build(&no_arrival)).unwrap();
    assert!(zone.arrival.is_none());
    assert_eq!(zone.faces.len(), 10);
}

#[test]
fn zon_111_build_bakes_faces_sub_cell_lists_cell_types_home_cells_deterministically() {
    let bytes = build(SOURCE);
    // ARCH-031: the same source builds the same bytes.
    assert_eq!(bytes, build(SOURCE));
    let zone = Zone::from_slice(&bytes).unwrap();

    // The placed shape's collision triangles come first, carried by its transform: rotated half
    // a turn about y, scaled by 2 in x and moved to its position.
    assert_eq!(zone.faces.len(), 10);
    assert_eq!(
        zone.faces[0].vertices,
        [[12., 4., 12.], [4., 4., 12.], [12., 4., 8.]]
    );
    assert_eq!(zone.faces[2].vertices[0], [14., 3., 11.]);
    assert!(zone.faces[..4].iter().all(|face| !face.wall));

    // Each face is listed in every sub-cell its x-z projection overlaps, in face order.
    assert_lists(&zone.header, &zone.grid.lists, &zone.faces);
    let arrival = zone.arrival.as_ref().unwrap();
    assert_lists(&zone.header, &arrival.lists, &arrival.faces);

    // `normal` where faces or objects lie, `absent` elsewhere, `no_camera` where the source says.
    assert_eq!(
        zone.grid.cell_types,
        [
            CellType::Normal,
            CellType::Normal,
            CellType::Absent,
            CellType::NoCamera
        ]
    );
    // The home cell is the main cell that holds the object's position.
    assert_eq!(zone.objects[0].home_cell, [0, 0]);
    let moved = SOURCE.replace("position = [12, 1, 11]", "position = [20, 1, 4]");
    let zone = Zone::from_slice(&build(&moved)).unwrap();
    assert_eq!(zone.objects[0].home_cell, [1, 0]);
    assert_eq!(zone.grid.cell_types[3], CellType::NoCamera);
    assert_lists(&zone.header, &zone.grid.lists, &zone.faces);
}
