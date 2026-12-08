#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_formats::{
    csb::{self, Csb, Tag, Writer},
    terrain::{self, LayerBlend, NO_TILE, WaterKind, decode_normal, encode_normal, tile_uvs},
};

const FIXTURE: &[u8] = include_bytes!("../fuzz/corpus/terrain_read/all-sections.csterrain");

fn rebuild(edit: impl Fn(Tag, Vec<u8>) -> Option<Vec<u8>>) -> Vec<u8> {
    let file = Csb::parse(FIXTURE, b'T').unwrap();
    let mut output = Writer::new(b'T', 1);
    for (tag, section) in file.sections() {
        if let Some(data) = edit(tag, section.to_vec()) {
            output = output.push(tag, data);
        }
    }
    output.finish()
}

fn replace(target: Tag, offset: usize, bytes: &[u8]) -> Vec<u8> {
    rebuild(|tag, mut data| {
        if tag == target {
            data[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        Some(data)
    })
}

fn refuse(bytes: &[u8], section: &str) {
    let error = terrain::validate(bytes).unwrap_err().to_string();
    assert!(error.contains(section), "{section}: {error}");
}

#[test]
fn t_ter_01_all_sections_round_trip_in_canonical_order() {
    let asset = terrain::read(FIXTURE).unwrap();
    assert_eq!(asset.header.samples_per_side, 33);
    assert_eq!(asset.header.origin, [-16.0, 8.0]);
    assert_eq!(asset.header.layer_blend, LayerBlend::Over);
    assert!(asset.header.colour_map_double_inset);
    assert_eq!(asset.heights[35], 2.0);
    assert_eq!(asset.normals.as_ref().unwrap()[35], [4096, 24576, -8192]);
    assert_eq!(asset.cells[1].tiles, [0, NO_TILE]);
    assert!(asset.cells[1].uses_colour_map(&asset));
    assert_eq!(asset.tiles.as_deref().unwrap(), ["textures/a.ktx2"]);
    assert_eq!(asset.colour_map.as_ref().unwrap().records[1], "");
    assert_eq!(asset.light_map.as_ref().unwrap().used_texels, 6);
    let water = asset.water.as_ref().unwrap();
    assert_eq!(water[0].kind, WaterKind::River);
    assert_eq!(water[1].kind, WaterKind::Pond);
    assert_eq!(water[0].vertices[1].bob_dir, 1);
    assert_eq!(water[0].vertices[2].colour, 0x80ffffff);
    assert_eq!(water[1].triangles().collect::<Vec<_>>(), [[2, 0, 1], [2, 1, 3]]);
    assert_eq!(terrain::write(&asset).unwrap(), FIXTURE);
    assert_eq!(terrain::write(&asset).unwrap(), terrain::write(&asset).unwrap());
}

#[test]
fn t_ter_01_minimal_sections_and_unknown_tag() {
    let mut asset = terrain::read(FIXTURE).unwrap();
    asset.normals = None;
    asset.tiles = None;
    asset.colour_map = None;
    asset.light_map = None;
    asset.water = None;
    let bytes = terrain::write(&asset).unwrap();
    let sections = Csb::parse(&bytes, b'T').unwrap();
    assert_eq!(
        sections.sections().map(|(tag, _)| tag).collect::<Vec<_>>(),
        [*b"HEAD", *b"HGHT", *b"CELL"]
    );
    assert_eq!(terrain::read(&bytes).unwrap(), asset);
    let mut writer = Writer::new(b'T', 1).push(*b"NEXT", vec![1, 2, 3]);
    for (tag, bytes) in sections.sections() {
        writer = writer.push(tag, bytes.to_vec());
    }
    assert_eq!(terrain::read(&writer.finish()).unwrap(), asset);
}

#[test]
fn t_ter_01_rejects_missing_truncated_and_overlong_sections() {
    for tag in [*b"HEAD", *b"HGHT", *b"CELL"] {
        let section = std::str::from_utf8(&tag).unwrap();
        refuse(&rebuild(|t, data| (t != tag).then_some(data)), section);
    }
    for target in [
        *b"HEAD", *b"HGHT", *b"NRML", *b"CELL", *b"TILE", *b"CMAP", *b"LMAP", *b"WATR",
    ] {
        let section = std::str::from_utf8(&target).unwrap();
        refuse(
            &rebuild(|tag, mut data| {
                if tag == target {
                    data.pop();
                }
                Some(data)
            }),
            section,
        );
        refuse(
            &rebuild(|tag, mut data| {
                if tag == target {
                    data.push(0);
                }
                Some(data)
            }),
            section,
        );
    }
}

#[test]
fn t_ter_01_rejects_invalid_header_and_heights() {
    for n in [0u32, 25, 34, 1033, u32::MAX] {
        refuse(&replace(*b"HEAD", 0, &n.to_le_bytes()), "HEAD");
    }
    for value in [0.0f32, -0.5, f32::INFINITY, f32::NAN] {
        refuse(&replace(*b"HEAD", 4, &value.to_le_bytes()), "HEAD");
    }
    refuse(&replace(*b"HEAD", 8, &f32::NEG_INFINITY.to_le_bytes()), "HEAD");
    for (offset, value) in [(16, 2), (17, 2), (18, 1), (19, 1)] {
        refuse(&replace(*b"HEAD", offset, &[value]), "HEAD");
    }
    refuse(&replace(*b"HGHT", 4, &f32::NAN.to_le_bytes()), "HGHT");
}

#[test]
fn t_ter_01_rejects_bad_cells_and_tiles_but_retains_layer_one_fallback() {
    for (offset, value) in [(4, 8), (5, 255), (6, 2), (7, 1)] {
        refuse(&replace(*b"CELL", offset, &[value]), "CELL");
    }
    refuse(&replace(*b"CELL", 2, &1u16.to_le_bytes()), "CELL");
    let bytes = replace(*b"CELL", 0, &100u16.to_le_bytes());
    let asset = terrain::read(&bytes).unwrap();
    assert!(asset.cells[0].uses_colour_map(&asset));
    for count in [2u32, 4096, u32::MAX] {
        refuse(&replace(*b"TILE", 0, &count.to_le_bytes()), "TILE");
    }
    refuse(&replace(*b"TILE", 6, b"T"), "TILE");
    refuse(&replace(*b"TILE", 6, &[255]), "TILE");
}

#[test]
fn t_ter_01_empty_tile_entries_round_trip_and_count_as_absent() {
    let mut asset = terrain::read(FIXTURE).unwrap();
    asset.tiles.as_mut().unwrap().push(String::new());
    asset.cells[0].tiles = [1, 0];
    asset.cells[0].colour_map_cell = false;
    asset.cells[1].tiles = [0, 1];
    asset.cells[1].colour_map_cell = false;

    let bytes = terrain::write(&asset).unwrap();
    terrain::validate(&bytes).unwrap();
    let loaded = terrain::read(&bytes).unwrap();
    assert_eq!(loaded, asset);
    assert!(loaded.cells[0].uses_colour_map(&loaded));
    assert!(!loaded.cells[1].uses_colour_map(&loaded));
    assert_eq!(loaded.tile_texture(1), None);
}

#[test]
fn t_ter_01_rejects_bad_map_records_and_light_fields() {
    refuse(&replace(*b"CMAP", 0, &[0, 0]), "CMAP");
    refuse(&replace(*b"CMAP", 2, &[3, 0]), "CMAP");
    refuse(&replace(*b"CMAP", 6, b"/"), "CMAP");
    let params = 2 + "textures/l.ktx2".len();
    refuse(&replace(*b"LMAP", 2, b"/"), "LMAP");
    refuse(&replace(*b"LMAP", params, &[5]), "LMAP");
    refuse(&replace(*b"LMAP", params + 1, &[0]), "LMAP");
    refuse(&replace(*b"LMAP", params + 2, &f32::NAN.to_le_bytes()), "LMAP");
}

#[test]
fn t_ter_01_rejects_bad_water_counts_headers_and_vertices() {
    for count in [3u32, 1025, u32::MAX] {
        refuse(&replace(*b"WATR", 0, &count.to_le_bytes()), "WATR");
    }
    let ids = "textures/water.ktx2".len() + "textures/caustics.cstexseq".len();
    let bounds = 4 + 9 + ids;
    let vertex = bounds + 24;
    for (offset, data) in [
        (4, &[2][..]),
        (5, &[1, 0]),
        (7, &[0, 0]),
        (5, &[255, 255, 255, 255]),
        (11, b"/"),
        (bounds, &f32::NAN.to_le_bytes()),
        (bounds + 12, &(-1.0f32).to_le_bytes()),
        (bounds + 16, &f32::INFINITY.to_le_bytes()),
        (vertex, &f32::NAN.to_le_bytes()),
        (vertex + 16, &f32::INFINITY.to_le_bytes()),
        (vertex + 24, &f32::NAN.to_le_bytes()),
        (vertex + 28, &[2]),
        (vertex + 29, &[1]),
        // The river record has a populated caustics reference and cannot be a pond.
        (4, &[1]),
        (vertex + 4 * 32, &[0]),
        (
            vertex + 4 * 32 + 33 + "textures/water.ktx2".len() - 4,
            &(-0.1f32).to_le_bytes(),
        ),
    ] {
        refuse(&replace(*b"WATR", offset, data), "WATR");
    }
}

#[test]
fn t_ter_01_preserves_folded_pond_grids() {
    let mut asset = terrain::read(FIXTURE).unwrap();
    let pond = &mut asset.water.as_mut().unwrap()[1];
    pond.vertices.swap(0, 1);
    let projected_winding: Vec<_> = pond
        .triangles()
        .map(|indices| {
            let [[ax, _, az], [bx, _, bz], [cx, _, cz]] = indices.map(|i| pond.vertices[i as usize].position);
            (bz - az) * (cx - ax) - (bx - ax) * (cz - az)
        })
        .collect();
    assert!(projected_winding[0] < 0.0 && projected_winding[1] > 0.0);
    let bytes = terrain::write(&asset).unwrap();
    terrain::validate(&bytes).unwrap();
    assert_eq!(terrain::read(&bytes).unwrap(), asset);
}

#[test]
fn t_ter_01_container_checks_apply_to_terrain() {
    let mut bytes = FIXTURE.to_vec();
    bytes[3] = b'Z';
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::Magic { .. }))
    ));
    let mut bytes = FIXTURE.to_vec();
    bytes[4] = 2;
    assert!(matches!(terrain::read(&bytes), Err(terrain::Error::Version(2))));
    let mut bytes = FIXTURE.to_vec();
    bytes[6] = 1;
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::Flags(1)))
    ));
    let mut bytes = FIXTURE.to_vec();
    bytes[8] = 65;
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::TooManySections(65)))
    ));
    let second = csb::HEADER_LEN + csb::ENTRY_LEN;
    let mut bytes = FIXTURE.to_vec();
    bytes[second..second + 4].copy_from_slice(b"HEAD");
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::Duplicate { .. }))
    ));
    let mut bytes = FIXTURE.to_vec();
    let head = csb::HEADER_LEN + 4;
    bytes.copy_within(head..head + 4, second + 4);
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::Overlap { .. }))
    ));
    let mut bytes = FIXTURE.to_vec();
    bytes[second + 4..second + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::OutOfRange { .. }))
    ));
    let mut bytes = FIXTURE.to_vec();
    bytes[second + 4] += 1;
    assert!(matches!(
        terrain::read(&bytes),
        Err(terrain::Error::Csb(csb::Error::Unaligned { .. }))
    ));
    let mut bytes = FIXTURE.to_vec();
    bytes[12 + 8 * 12] = 1;
    refuse(&bytes, "CSBT");
}

#[test]
fn t_ter_01_writer_rejects_invalid_model() {
    let asset = terrain::read(FIXTURE).unwrap();
    let mut bad = asset.clone();
    bad.heights.pop();
    assert!(terrain::write(&bad).is_err());
    let mut bad = asset.clone();
    bad.normals.as_mut().unwrap().pop();
    assert!(terrain::write(&bad).is_err());
    let mut bad = asset.clone();
    bad.cells[14].orientations[0] = 8;
    assert!(terrain::write(&bad).is_err());
    let mut bad = asset.clone();
    bad.tiles.as_mut().unwrap()[0] = "a".repeat(256);
    assert!(terrain::write(&bad).is_err());
    let mut bad = asset.clone();
    bad.colour_map.as_mut().unwrap().records.pop();
    assert!(terrain::write(&bad).is_err());
    let mut bad = asset;
    bad.water.as_mut().unwrap()[0].vertices.pop();
    assert!(terrain::write(&bad).is_err());
}

#[test]
fn t_ter_01_xyz_snorm_preserves_magnitude() {
    for (normal, encoded) in [
        ([0.0, 0.0, 1.0], [0, 0, 32767]),
        ([0.0, 0.0, -1.0], [0, 0, -32767]),
        ([1.0, 0.0, 0.0], [32767, 0, 0]),
        ([-1.0, 0.0, 0.0], [-32767, 0, 0]),
        ([0.0, 1.0, 0.0], [0, 32767, 0]),
        ([0.0, -1.0, 0.0], [0, -32767, 0]),
        ([0.0; 3], [0; 3]),
        (
            [-32768.0 / 32767.0, 8192.0 / 32767.0, -4096.0 / 32767.0],
            [i16::MIN, 8192, -4096],
        ),
    ] {
        assert_eq!(encode_normal(normal), Some(encoded));
        assert_eq!(decode_normal(encoded), normal);
    }
    assert_eq!(encode_normal([f32::NAN, 0.0, 1.0]), None);
    let normal = [0.25, 0.5, -0.125];
    let packed = encode_normal(normal).unwrap();
    assert_eq!(packed, [8192, 16384, -4096]);
    for (decoded, expected) in decode_normal(packed).into_iter().zip(normal) {
        assert!((decoded - expected).abs() <= 0.5 / 32767.0);
    }
    let legacy_section = rebuild(|tag, data| {
        Some(if tag == *b"NRML" {
            vec![0; 33 * 33 * 4]
        } else {
            data
        })
    });
    refuse(&legacy_section, "NRML");
}

#[test]
fn t_ter_03_tile_orientations_and_colour_record_edges() {
    let uv = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    for (code, corners) in [
        [0, 1, 2, 3],
        [1, 3, 0, 2],
        [3, 2, 1, 0],
        [2, 0, 3, 1],
        [1, 0, 3, 2],
        [0, 2, 1, 3],
        [2, 3, 0, 1],
        [3, 1, 2, 0],
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(tile_uvs(code as u8), Some(corners.map(|index| uv[index])));
    }
    assert_eq!(tile_uvs(8), None);

    let terrain = terrain::read(FIXTURE).unwrap();
    let map = terrain.colour_map.unwrap();
    assert_eq!(map.sample_uv([0, 0], [16, 16], 16), Some([15.0 / 16.0; 2]));
    assert_eq!(map.sample_uv([1, 1], [16, 16], 16), Some([1.0 / 16.0; 2]));
}

#[test]
fn t_wrn_03_colour_map_step_between_insets() {
    let map = terrain::read(FIXTURE).unwrap().colour_map.unwrap();
    // Cell (19, 22) in record (1, 1) starts at u_min = 3/16 and ends at v_max = 7/16.
    // With inset(t) = (126*t + 1)/128, the first inset gives 394/2048 and 898/2048.
    // Adding/subtracting 1/16 gives 522/2048 and 770/2048 for the second inset.
    let left = 394.0 / 2048.0;
    let far = 898.0 / 2048.0;
    let right = 67820.0 / 262144.0;
    let near = 99068.0 / 262144.0;
    assert_eq!(
        map.cell_uvs([19, 22], 128, true).unwrap(),
        [[left, near], [right, near], [left, far], [right, far]]
    );
}
