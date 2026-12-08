use super::*;

// The fixture has one empty TrueType glyph and a format-0 cmap. It is generated for this test.
fn tiny_font(directory_offset: u32) -> Vec<u8> {
    let mut head = vec![0; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1024u16.to_be_bytes());
    let mut hhea = vec![0; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
    let mut maxp = vec![0; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
    let mut cmap = vec![0; 274];
    cmap[2..4].copy_from_slice(&1u16.to_be_bytes());
    cmap[8..12].copy_from_slice(&12u32.to_be_bytes());
    cmap[14..16].copy_from_slice(&262u16.to_be_bytes());
    let mut name = vec![0; 6];
    name[4..6].copy_from_slice(&6u16.to_be_bytes());
    let mut post = vec![0; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
    let tables = [
        (*b"cmap", cmap),
        (*b"glyf", vec![]),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", vec![0; 4]),
        (*b"loca", vec![0; 4]),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut data = Vec::new();
    let directory_size = 12 + tables.len() as u32 * 16;
    for (tag, table) in tables {
        let offset = directory_offset + directory_size + data.len() as u32;
        out.extend_from_slice(&tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&(table.len() as u32).to_be_bytes());
        data.extend_from_slice(&table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    out.extend_from_slice(&data);
    out
}

#[test] // STR-020, PKG-091. T-STR-03 rendering lives in the text engine.
fn font_asset_checks_all_faces() {
    let font = tiny_font(0);
    assert_eq!(
        validate(&font).unwrap(),
        FontInfo {
            faces: 1,
            collection: false
        }
    );
    let first = tiny_font(20);
    let second_offset = 20 + first.len() as u32;
    let mut collection = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    collection.extend_from_slice(&20u32.to_be_bytes());
    collection.extend_from_slice(&second_offset.to_be_bytes());
    collection.extend_from_slice(&first);
    collection.extend_from_slice(&tiny_font(second_offset));
    assert_eq!(
        validate(&collection).unwrap(),
        FontInfo {
            faces: 2,
            collection: true
        }
    );
    collection[second_offset as usize] = 0xff;
    assert!(matches!(
        validate(&collection),
        Err(FontError::Face { index: 1, .. })
    ));
    assert!(validate(&font[..50]).is_err());
    assert!(validate(b"ttcf\0\x01\0\0\0\0\0\0").is_err());
}
