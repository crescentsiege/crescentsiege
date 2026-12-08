#![cfg(test)]

use cs_formats::{
    csb::{Csb, Tag, Writer},
    walk::{
        self, CELL_BLOCKED, CELL_WALKABLE, Error, FLAG_Z_HIGH_CLOSED, FORMAT_VERSION, Flags, Header, KIND,
        MAX_CELL_SIZE, MAX_CELLS, MAX_DIMENSION, MIN_CELL_SIZE, WalkGrid,
    },
};

fn sample_4x4(z_high_closed: bool) -> WalkGrid {
    // Row-major (j * 4 + i), intentionally asymmetric so transposing or shifting changes walkability.
    let cells = vec![
        1, 0, 1, 0, // j = 0
        0, 1, 1, 1, // j = 1
        1, 1, 0, 0, // j = 2
        0, 0, 1, 1, // j = 3
    ];
    WalkGrid::new([-2.0, 4.0], 2.0, 4, 4, Flags { z_high_closed }, cells).unwrap()
}

fn changed(base: &[u8], tag: Tag, edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut writer = Writer::new(KIND, FORMAT_VERSION);
    let mut edit = Some(edit);
    for (key, data) in Csb::parse(base, KIND).unwrap().sections() {
        let mut data = data.to_vec();
        if key == tag {
            edit.take().unwrap()(&mut data);
        }
        writer = writer.push(key, data);
    }
    writer.finish()
}

fn raw_walk(version: u16, head: Vec<u8>, cell: Vec<u8>) -> Vec<u8> {
    Writer::new(KIND, version)
        .push(*b"HEAD", head)
        .push(*b"CELL", cell)
        .finish()
}

fn encode_head(origin: [f32; 2], cell_size: f32, columns: u32, rows: u32, flags: u32) -> Vec<u8> {
    let mut s = Writer::section();
    s.f32s(&origin).f32(cell_size).u32(columns).u32(rows).u32(flags);
    s.finish()
}

#[test] // T-SVD-01: round-trip, section order, determinism, boundary dimensions and unknown sections.
fn t_svd_01_round_trip_and_boundaries() {
    for z_high_closed in [false, true] {
        let grid = sample_4x4(z_high_closed);
        let bytes = grid.to_bytes().unwrap();
        // Deterministic output (PKG-102).
        assert_eq!(bytes, grid.to_bytes().unwrap());
        assert_eq!(&bytes[..4], b"CSBW");

        let file = Csb::parse(&bytes, KIND).unwrap();
        assert_eq!(file.version(), FORMAT_VERSION);
        let tags: Vec<_> = file.sections().map(|(tag, _)| tag).collect();
        assert_eq!(tags, [*b"HEAD", *b"CELL"]);

        walk::validate(&bytes).unwrap();
        assert_eq!(WalkGrid::from_slice(&bytes).unwrap(), grid);

        // Unknown sections are skipped (PKG-101).
        let mut with_extra = Writer::new(KIND, FORMAT_VERSION).push(*b"XTRA", vec![9, 8, 7]);
        for (tag, content) in file.sections() {
            with_extra = with_extra.push(tag, content.to_vec());
        }
        let extra_bytes = with_extra.finish();
        walk::validate(&extra_bytes).unwrap();
        assert_eq!(WalkGrid::from_slice(&extra_bytes).unwrap(), grid);
    }

    // Boundary cell sizes and grid dimensions (SVD-020).
    for (cell_size, columns, rows) in [
        (MIN_CELL_SIZE, 1, 1),
        (MAX_CELL_SIZE, 1, 1),
        (1.0, MAX_DIMENSION, 1),
        (1.0, 1, MAX_DIMENSION),
    ] {
        let count = (columns * rows) as usize;
        let grid = WalkGrid::new(
            [0.0, 0.0],
            cell_size,
            columns,
            rows,
            Flags::default(),
            vec![CELL_WALKABLE; count],
        )
        .unwrap();
        let bytes = grid.to_bytes().unwrap();
        walk::validate(&bytes).unwrap();
        assert_eq!(WalkGrid::from_slice(&bytes).unwrap(), grid);
    }

    // Exact MAX_CELLS (4096 * 4096 = 16,777,216) is accepted by header validation.
    let max_header = Header {
        origin: [0.0, 0.0],
        cell_size: 1.0,
        columns: 4_096,
        rows: 4_096,
        flags: Flags::default(),
    };
    assert_eq!(max_header.cell_count(), Some(MAX_CELLS));
    max_header.validate().unwrap();
    assert_eq!(Flags::from_bits(0), Some(Flags { z_high_closed: false }));
    assert_eq!(
        Flags::from_bits(FLAG_Z_HIGH_CLOSED),
        Some(Flags { z_high_closed: true })
    );
    assert_eq!(Flags::from_bits(2), None);
}

#[test] // T-SVD-01: refuse out-of-range sizes, bad floats, unknown flags, invalid cell values and bad versions.
fn t_svd_01_refuses_invalid_headers_and_cells() {
    let base = sample_4x4(false).to_bytes().unwrap();

    // Wrong CSB magic.
    let wrong_magic = Writer::new(b'Z', FORMAT_VERSION)
        .push(*b"HEAD", encode_head([0.0, 0.0], 1.0, 1, 1, 0))
        .push(*b"CELL", vec![CELL_BLOCKED])
        .finish();
    assert!(walk::validate(&wrong_magic).is_err());

    // Unsupported format versions.
    for version in [0, 2, u16::MAX] {
        let bytes = raw_walk(version, encode_head([0.0, 0.0], 1.0, 1, 1, 0), vec![CELL_BLOCKED]);
        assert_eq!(walk::validate(&bytes), Err(Error::Version(version)));
    }

    // Invalid HEAD fields (checked before any CELL allocation).
    let bad_heads: &[(&str, Vec<u8>)] = &[
        ("nan origin x", encode_head([f32::NAN, 0.0], 1.0, 1, 1, 0)),
        ("inf origin z", encode_head([0.0, f32::INFINITY], 1.0, 1, 1, 0)),
        (
            "neg-inf origin x",
            encode_head([f32::NEG_INFINITY, 0.0], 1.0, 1, 1, 0),
        ),
        ("nan cell_size", encode_head([0.0, 0.0], f32::NAN, 1, 1, 0)),
        ("inf cell_size", encode_head([0.0, 0.0], f32::INFINITY, 1, 1, 0)),
        ("zero cell_size", encode_head([0.0, 0.0], 0.0, 1, 1, 0)),
        ("negative cell_size", encode_head([0.0, 0.0], -1.0, 1, 1, 0)),
        ("below min cell_size", encode_head([0.0, 0.0], 0.249_999, 1, 1, 0)),
        ("above max cell_size", encode_head([0.0, 0.0], 64.000_1, 1, 1, 0)),
        ("zero columns", encode_head([0.0, 0.0], 1.0, 0, 4, 0)),
        ("zero rows", encode_head([0.0, 0.0], 1.0, 4, 0, 0)),
        ("columns above 8192", encode_head([0.0, 0.0], 1.0, 8_193, 1, 0)),
        ("rows above 8192", encode_head([0.0, 0.0], 1.0, 1, 8_193, 0)),
        ("u32 max columns", encode_head([0.0, 0.0], 1.0, u32::MAX, 1, 0)),
        // Oversized products checked before allocation (CELL has only 1 byte).
        (
            "product > 16M (4096x4097)",
            encode_head([0.0, 0.0], 1.0, 4_096, 4_097, 0),
        ),
        (
            "product > 16M (8192x2049)",
            encode_head([0.0, 0.0], 1.0, 8_192, 2_049, 0),
        ),
        (
            "product > 16M (8192x8192)",
            encode_head([0.0, 0.0], 1.0, 8_192, 8_192, 0),
        ),
        ("unknown flag bit 1", encode_head([0.0, 0.0], 1.0, 1, 1, 1 << 1)),
        ("unknown flag bit 31", encode_head([0.0, 0.0], 1.0, 1, 1, 1 << 31)),
        ("all flag bits set", encode_head([0.0, 0.0], 1.0, 1, 1, u32::MAX)),
    ];
    for (label, head) in bad_heads {
        let bytes = raw_walk(FORMAT_VERSION, head.clone(), vec![CELL_BLOCKED]);
        let err = walk::validate(&bytes).unwrap_err().to_string();
        assert!(err.contains("HEAD"), "{label}: expected HEAD error, got: {err}");
        assert!(WalkGrid::from_slice(&bytes).is_err(), "{label}");
    }

    // Invalid cell values in CELL (first, middle, last).
    for (index, bad_value) in [(0, 2u8), (7, 42u8), (15, 255u8)] {
        let bad = changed(&base, *b"CELL", |bytes| bytes[index] = bad_value);
        let err = walk::validate(&bad).unwrap_err().to_string();
        assert!(err.contains("CELL"), "cell[{index}]={bad_value}: {err}");
        assert!(WalkGrid::from_slice(&bad).is_err());
    }
}

#[test] // T-SVD-01: truncated files, missing sections, trailing bytes and oversized counts.
fn t_svd_01_refuses_truncation_missing_sections_and_trailing_bytes() {
    let base = sample_4x4(true).to_bytes().unwrap();

    // Every strict prefix of the container is refused.
    for cut in 0..base.len() {
        assert!(
            walk::validate(&base[..cut]).is_err(),
            "prefix of length {cut} should fail"
        );
    }

    // Truncated HEAD and truncated CELL sections.
    for tag in [*b"HEAD", *b"CELL"] {
        let short = changed(&base, tag, |bytes| {
            bytes.pop();
        });
        assert!(walk::validate(&short).is_err(), "truncated {tag:?}");

        let empty = changed(&base, tag, Vec::clear);
        assert!(walk::validate(&empty).is_err(), "empty {tag:?}");

        let extra = changed(&base, tag, |bytes| bytes.push(0));
        assert!(walk::validate(&extra).is_err(), "trailing byte in {tag:?}");
    }

    // Missing required sections.
    let only_head = Writer::new(KIND, FORMAT_VERSION)
        .push(*b"HEAD", encode_head([0.0, 0.0], 1.0, 1, 1, 0))
        .finish();
    assert!(walk::validate(&only_head).is_err());

    let only_cell = Writer::new(KIND, FORMAT_VERSION)
        .push(*b"CELL", vec![CELL_WALKABLE])
        .finish();
    assert!(walk::validate(&only_cell).is_err());

    // Valid header dimensions (4096x4096 = 16M) but tiny CELL section: rejected before allocation.
    let huge_claimed = raw_walk(
        FORMAT_VERSION,
        encode_head([0.0, 0.0], 1.0, 4_096, 4_096, 0),
        vec![0; 16],
    );
    let err = WalkGrid::from_slice(&huge_claimed).unwrap_err().to_string();
    assert!(err.contains("CELL"), "{err}");
}

#[test] // Producer writer API refuses invalid models before encoding.
fn writer_refuses_invalid_models() {
    assert!(WalkGrid::new([0.0, 0.0], 1.0, 2, 2, Flags::default(), vec![1, 0, 1]).is_err());
    assert!(WalkGrid::new([0.0, 0.0], 1.0, 2, 2, Flags::default(), vec![1, 0, 1, 0, 1]).is_err());
    assert!(WalkGrid::new([0.0, 0.0], 1.0, 2, 2, Flags::default(), vec![1, 2, 0, 1]).is_err());
    assert!(WalkGrid::new([0.0, 0.0], 0.1, 2, 2, Flags::default(), vec![0; 4]).is_err());
    assert!(WalkGrid::new([0.0, 0.0], 1.0, 0, 2, Flags::default(), Vec::new()).is_err());

    // Mutating a previously valid grid into an invalid state is caught by to_bytes().
    let mut grid = sample_4x4(false);
    grid.cells[5] = 3;
    assert!(grid.to_bytes().is_err());

    let mut grid = sample_4x4(false);
    grid.header.cell_size = 65.0;
    assert!(grid.to_bytes().is_err());
}

#[test] // T-SVD-01 (SVD-021): hand-computed 4x4 cell lookups at centres, every edge, every corner, outside, with z_high_closed off and on.
fn t_svd_01_cell_lookups_4x4_grid() {
    // Grid: origin = (-2.0, 4.0), cell_size = 2.0, columns = 4, rows = 4.
    // World extent: x in [-2, 6], z in [4, 12].
    let open = sample_4x4(false);
    let closed = sample_4x4(true);

    let expected_walkable = [
        [true, false, true, false], // j = 0: [0..4]
        [false, true, true, true],  // j = 1
        [true, true, false, false], // j = 2
        [false, false, true, true], // j = 3
    ];

    // 1. All 16 cell centres: identical for both z_high_closed settings.
    for j in 0u32..4 {
        for i in 0u32..4 {
            let x = -2.0 + (i as f32 + 0.5) * 2.0;
            let z = 4.0 + (j as f32 + 0.5) * 2.0;
            let walkable = expected_walkable[j as usize][i as usize];

            assert_eq!(open.cell([x, z]), Some([i, j]), "open centre ({i},{j})");
            assert_eq!(open.is_walkable([x, z]), walkable, "open walkable ({i},{j})");
            assert_eq!(closed.cell([x, z]), Some([i, j]), "closed centre ({i},{j})");
            assert_eq!(closed.is_walkable([x, z]), walkable, "closed walkable ({i},{j})");
        }
    }

    // 2. Every vertical (constant-x) edge at each row's z-centre: x = -2, 0, 2, 4, 6.
    // X is always low-closed, high-open: kx in 0..4 maps to i = kx; kx = 4 is outside.
    for j in 0u32..4 {
        let z = 4.0 + (j as f32 + 0.5) * 2.0;
        for kx in 0u32..=4 {
            let x = -2.0 + (kx as f32) * 2.0;
            let expected = (kx < 4).then_some([kx, j]);
            let walkable = expected.is_some_and(|[i, j]| expected_walkable[j as usize][i as usize]);

            assert_eq!(open.cell([x, z]), expected, "open v-edge kx={kx} j={j}");
            assert_eq!(open.is_walkable([x, z]), walkable);
            assert_eq!(closed.cell([x, z]), expected, "closed v-edge kx={kx} j={j}");
            assert_eq!(closed.is_walkable([x, z]), walkable);
        }
    }

    // 3. Every horizontal (constant-z) edge at each column's x-centre: z = 4, 6, 8, 10, 12.
    // With z_high_closed = false: kz in 0..4 maps to j = kz; kz = 4 is outside.
    // With z_high_closed = true:  kz = 0 is outside; kz in 1..=4 maps to j = kz - 1.
    for i in 0u32..4 {
        let x = -2.0 + (i as f32 + 0.5) * 2.0;
        for kz in 0u32..=4 {
            let z = 4.0 + (kz as f32) * 2.0;

            let expected_open = (kz < 4).then_some([i, kz]);
            let walkable_open = expected_open.is_some_and(|[i, j]| expected_walkable[j as usize][i as usize]);
            assert_eq!(open.cell([x, z]), expected_open, "open h-edge i={i} kz={kz}");
            assert_eq!(open.is_walkable([x, z]), walkable_open);

            let expected_closed = (kz >= 1).then(|| [i, kz - 1]);
            let walkable_closed =
                expected_closed.is_some_and(|[i, j]| expected_walkable[j as usize][i as usize]);
            assert_eq!(
                closed.cell([x, z]),
                expected_closed,
                "closed h-edge i={i} kz={kz}"
            );
            assert_eq!(closed.is_walkable([x, z]), walkable_closed);
        }
    }

    // 4. Every corner (all 25 lattice intersections including all 4 outer corners).
    for kz in 0u32..=4 {
        let z = 4.0 + (kz as f32) * 2.0;
        for kx in 0u32..=4 {
            let x = -2.0 + (kx as f32) * 2.0;

            let expected_open = (kx < 4 && kz < 4).then_some([kx, kz]);
            let walkable_open = expected_open.is_some_and(|[i, j]| expected_walkable[j as usize][i as usize]);
            assert_eq!(open.cell([x, z]), expected_open, "open corner ({kx},{kz})");
            assert_eq!(open.is_walkable([x, z]), walkable_open);

            let expected_closed = (kx < 4 && kz >= 1).then(|| [kx, kz - 1]);
            let walkable_closed =
                expected_closed.is_some_and(|[i, j]| expected_walkable[j as usize][i as usize]);
            assert_eq!(closed.cell([x, z]), expected_closed, "closed corner ({kx},{kz})");
            assert_eq!(closed.is_walkable([x, z]), walkable_closed);
        }
    }

    // Spot-check the 4 outer corners explicitly.
    assert_eq!(open.cell([-2.0, 4.0]), Some([0, 0]));
    assert!(open.is_walkable([-2.0, 4.0]));
    assert_eq!(open.cell([6.0, 4.0]), None);
    assert_eq!(open.cell([-2.0, 12.0]), None);
    assert_eq!(open.cell([6.0, 12.0]), None);

    assert_eq!(closed.cell([-2.0, 4.0]), None);
    assert!(!closed.is_walkable([-2.0, 4.0]));
    assert_eq!(closed.cell([6.0, 4.0]), None);
    assert_eq!(closed.cell([-2.0, 12.0]), Some([0, 3]));
    assert!(!closed.is_walkable([-2.0, 12.0])); // cell (0, 3) is 0
    assert_eq!(closed.cell([4.0, 12.0]), Some([3, 3]));
    assert!(closed.is_walkable([4.0, 12.0])); // cell (3, 3) is 1
    assert_eq!(closed.cell([6.0, 12.0]), None);

    // 5. Epsilon steps around z_high_closed boundary.
    assert_eq!(closed.cell([-1.0, 4.000_1]), Some([0, 0]));
    assert_eq!(closed.cell([-1.0, 6.0]), Some([0, 0]));
    assert_eq!(closed.cell([-1.0, 6.000_1]), Some([0, 1]));
    assert_eq!(closed.cell([-1.0, 12.0]), Some([0, 3]));
    assert_eq!(closed.cell([-1.0, 12.000_1]), None);

    // 6. Points outside the grid in every direction, plus non-finite coordinates.
    let outside = [
        [-2.000_1, 8.0],
        [6.000_1, 8.0],
        [2.0, 3.999_9],
        [2.0, 12.000_1],
        [-100.0, -100.0],
        [100.0, -100.0],
        [-100.0, 100.0],
        [100.0, 100.0],
        [f32::NAN, 8.0],
        [2.0, f32::NAN],
        [f32::INFINITY, 8.0],
        [f32::NEG_INFINITY, 8.0],
        [2.0, f32::INFINITY],
        [2.0, f32::NEG_INFINITY],
    ];
    for point in outside {
        assert_eq!(open.cell(point), None, "open outside {point:?}");
        assert!(!open.is_walkable(point));
        assert_eq!(closed.cell(point), None, "closed outside {point:?}");
        assert!(!closed.is_walkable(point));
    }
}

#[test]
fn lookup_preserves_edge_ownership_when_normalization_rounds() {
    let tiny = f32::MIN_POSITIVE;
    let mut grid = sample_4x4(true);
    grid.header.origin = [-2.0, -2.0];
    assert_eq!(grid.cell([-tiny, tiny]), Some([0, 1]));
    assert_eq!(grid.cell([0.0, 0.0]), Some([1, 0]));

    grid.header.origin = [tiny, -tiny];
    assert_eq!(grid.cell([2.0, 2.0]), Some([0, 1]));
}
