#![cfg(test)]

use cs_formats::{
    csb::{Csb, Tag, Writer},
    zone::{self, AreaShape, CellType, GridLists, Zone},
};

const ALL: &[u8] = include_bytes!("../fuzz/corpus/zone_parse/all_sections.cszone");
const REQUIRED: &[u8] = include_bytes!("../fuzz/corpus/zone_parse/required_only.cszone");

#[test]
fn t_zon_01_read_all_sections_and_round_trip() {
    let zone = Zone::from_slice(ALL).unwrap();
    assert_eq!(zone.header.grid_origin, [-4.0, -8.0]);
    assert_eq!(zone.header.main_cell([-4.0, -8.0]), Some([0, 0]));
    assert_eq!(zone.header.main_cell([-4.001, -8.0]), None);
    assert_eq!(zone.header.main_cell([4.0, -8.0]), None);
    assert_eq!(zone.header.sub_cell([3.999, -0.001]), Some([3, 3]));
    assert_eq!(zone.shapes, ["shapes/test.glb"]);
    assert_eq!(zone.objects[0].rotation, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(zone.objects[0].home_cell, [1, 0]);
    assert!(zone.objects[0].flags.movable && zone.objects[0].flags.part_collision);
    assert_eq!(zone.objects[1].link_state, 11);
    assert!(zone.objects[1].flags.server_owned);
    assert_eq!(zone.object_effects[0].object, 1);
    assert_eq!(
        zone.grid.cell_types,
        [
            CellType::Absent,
            CellType::Normal,
            CellType::NoCamera,
            CellType::Absent
        ]
    );
    assert_eq!(zone.grid.lists.at(&zone.header, [2, 0]), Some(&[1, 0, 1][..]));
    assert_eq!(zone.grid.lists.at(&zone.header, [3, 0]), Some(&[][..]));
    assert_eq!(zone.grid.lists.at(&zone.header, [0, 2]), Some(&[0][..]));
    assert_eq!(zone.grid.lists.at(&zone.header, [1, 1]), None);
    assert_eq!(zone.grid.lists.list(1, 4), None);
    assert!(zone.faces[0].arrival && zone.faces[1].wall);
    let arrival = zone.arrival.as_ref().unwrap();
    assert!(arrival.faces[0].wall);
    assert_eq!(arrival.lists.at(&zone.header, [3, 0]), Some(&[0][..]));
    assert_eq!(arrival.lists.at(&zone.header, [1, 3]), Some(&[0][..]));
    assert_eq!(zone.areas[0].text, "area.notice");
    assert!(matches!(
        zone.areas[1].shape,
        AreaShape::Circle { radius: 1.0, .. }
    ));
    assert_eq!(zone.sound_areas[0].set, 0);
    assert_eq!(zone.sound_sets[0].loops[0].interval, 1.25);
    assert_eq!(zone.sound_sets[0].music.as_deref(), Some("music/song.ogg"));
    assert_eq!(zone.lights[0].range, 17.5);
    assert_eq!(zone.flags[0].emblem_slot, 37);
    assert_eq!(zone.flags[0].amplitude, -0.75);
    assert_eq!(zone.birds[0].speed, -2.0);

    let bytes = zone.to_bytes().unwrap();
    let expected_tags: Vec<_> = Csb::parse(ALL, b'Z')
        .unwrap()
        .sections()
        .map(|(tag, _)| tag)
        .collect();
    let written_tags: Vec<_> = Csb::parse(&bytes, b'Z')
        .unwrap()
        .sections()
        .map(|(tag, _)| tag)
        .collect();
    assert_eq!(written_tags, expected_tags);
    assert_eq!(bytes, zone.to_bytes().unwrap());
    assert_eq!(zone, Zone::from_slice(&bytes).unwrap());

    let required = Zone::from_slice(REQUIRED).unwrap();
    assert!(required.arrival.is_none());
    assert!(required.faces.is_empty());
    assert_eq!(required, Zone::from_slice(&required.to_bytes().unwrap()).unwrap());
}

fn changed(tag: Tag, edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut writer = Writer::new(b'Z', 1);
    let mut edit = Some(edit);
    for (key, data) in Csb::parse(ALL, b'Z').unwrap().sections() {
        let mut data = data.to_vec();
        if key == tag {
            edit.take().unwrap()(&mut data);
        }
        writer = writer.push(key, data);
    }
    writer.finish()
}

#[test]
fn t_zon_01_bad_indices_counts_geometry_and_reserved_fields() {
    let u32_at = |tag, offset, value: u32| {
        changed(tag, |bytes| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        })
    };
    let u16_at = |tag, offset, value: u16| {
        changed(tag, |bytes| {
            bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes())
        })
    };
    let u8_at = |tag, offset, value: u8| changed(tag, |bytes| bytes[offset] = value);

    for (tag, bytes) in [
        (*b"SHAP", u32_at(*b"SHAP", 0, 65_536)),
        (*b"OBJS", u32_at(*b"OBJS", 4, 1)),
        (*b"OBJS", u16_at(*b"OBJS", 48, 0)), // In-grid, absent.
        (*b"OBJS", u16_at(*b"OBJS", 48, 2)), // Outside grid.
        (*b"OBJS", u32_at(*b"OBJS", 32, 0.998f32.to_bits())), // Quaternion w.
        (*b"OBJS", u32_at(*b"OBJS", 28, f32::NAN.to_bits())),
        (*b"OBJS", u8_at(*b"OBJS", 63, 1)),
        (*b"OFXS", u32_at(*b"OFXS", 4, 2)),
        (*b"OFXS", u32_at(*b"OFXS", 0, 3)),
        (*b"GRID", u8_at(*b"GRID", 0, 3)),
        (*b"GRID", u32_at(*b"GRID", 4, 65_536)),
        (*b"GRID", u32_at(*b"GRID", 8, 2)),
        (*b"XGRD", u32_at(*b"XGRD", 8, 1)),
        (*b"FACE", u32_at(*b"FACE", 0, 1_048_577)),
        (*b"FACE", u8_at(*b"FACE", 40, 4)),
        (*b"AREA", u32_at(*b"AREA", 8, 2.0f32.to_bits())), // min x > max x.
        (*b"AREA", u32_at(*b"AREA", 0, 4097)),
        (*b"SOND", u32_at(*b"SOND", 0, 257)),
        (
            *b"SOND",
            changed(*b"SOND", |bytes| {
                let end = bytes.len();
                bytes[end - 4..end - 2].copy_from_slice(&1u16.to_le_bytes());
            }),
        ),
        (*b"LGHT", u32_at(*b"LGHT", 16, (-0.5f32).to_bits())),
        (*b"FLAG", u8_at(*b"FLAG", 46, 65)),
        (*b"BIRD", u32_at(*b"BIRD", 0, 257)),
    ] {
        let error = zone::validate(&bytes).unwrap_err().to_string();
        assert!(error.contains(str::from_utf8(&tag).unwrap()), "{error}");
    }

    // 257 lists of 65,535 indices exceed the grid-wide limit by 65,279.
    let lists = vec![0; 65_535];
    assert!(
        GridLists::from_lists(
            &[CellType::Normal, CellType::Normal],
            16,
            std::iter::repeat_n(lists.as_slice(), 257).chain(std::iter::repeat_n(&[][..], 255)),
        )
        .is_err()
    );
}

#[test]
fn t_zon_01_truncation_dependencies_padding_and_unknown_sections() {
    let all = Csb::parse(ALL, b'Z').unwrap();
    for (tag, _) in all.sections() {
        let short = changed(tag, |bytes| {
            bytes.pop();
        });
        assert!(zone::validate(&short).is_err(), "{tag:?}");
    }
    for missing in [*b"HEAD", *b"GRID", *b"SHAP", *b"XFAC", *b"XGRD"] {
        let mut writer = Writer::new(b'Z', 1);
        for (tag, content) in all.sections().filter(|(tag, _)| *tag != missing) {
            writer = writer.push(tag, content.to_vec());
        }
        assert!(zone::validate(&writer.finish()).is_err(), "{missing:?}");
    }
    let grid_padding = changed(*b"GRID", |bytes| {
        // HEAD will now describe a single cell, making the second GRID byte padding.
        bytes[0] = 1;
    });
    let mut writer = Writer::new(b'Z', 1);
    for (tag, bytes) in Csb::parse(&grid_padding, b'Z').unwrap().sections() {
        let mut bytes = bytes.to_vec();
        if tag == *b"HEAD" {
            bytes[16..20].copy_from_slice(&[1, 0, 1, 0]);
        }
        writer = writer.push(tag, bytes);
    }
    assert!(
        zone::validate(&writer.finish())
            .unwrap_err()
            .to_string()
            .contains("reserved bytes")
    );
    let mut writer = Writer::new(b'Z', 1).push(*b"MORE", vec![1, 2, 3]);
    for (tag, content) in all.sections() {
        writer = writer.push(tag, content.to_vec());
    }
    assert_eq!(
        Zone::from_slice(&writer.finish()).unwrap(),
        Zone::from_slice(ALL).unwrap()
    );
}

#[test]
fn writer_rejects_invalid_model() {
    let mut zone = Zone::from_slice(ALL).unwrap();
    zone.grid.cell_types.swap(0, 1);
    assert!(zone.to_bytes().is_err());
    let mut zone = Zone::from_slice(ALL).unwrap();
    zone.object_effects[0].scale = 0.0;
    assert!(zone.to_bytes().is_err());
}
