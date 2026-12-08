//! T-TBL-03 (TBL-031): a 100,000-row, 40-column table loads in under 50 ms and lookup by key takes under
//! 1 µs.
//!
//! Timing is only meaningful in release mode, so the test is ignored by default. Run it with:
//!
//! ```text
//! cargo test --release -p cs-formats --test perf -- --ignored --nocapture
//! ```
//!
//! The reference hardware is not defined yet (spec#4), so the numbers it prints are provisional; the
//! assertions apply in release builds only.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use cs_formats::table::{InputValue, NoResolver, RowInput, Schema, Table, TableBuilder};

const ROWS: u32 = 100_000;
const COLUMNS: usize = 40;

/// Column types cycled through for columns 1..40.
const TYPES: &[&str] = &[
    "type = \"u8\"",
    "type = \"i16\"\nmin = -5000\nmax = 5000",
    "type = \"u32\"",
    "type = \"i64\"",
    "type = \"f32\"",
    "type = \"f64\"\nmin = 0\nmax = 1000000",
    "type = \"bool\"",
    "type = \"string\"\nmax_len = 32",
    "type = \"enum\"\nvalues = [\"a\", \"b\", \"c\", \"d\", \"e\", \"f\", \"g\", \"h\"]",
    "type = \"flags\"\nvalues = [\"a\", \"b\", \"c\", \"d\", \"e\", \"f\", \"g\", \"h\"]",
    "type = \"text\"",
    "type = \"list<u16>\"\nmax_items = 4",
    "type = \"array<i32, 2>\"",
    "type = \"u32\"\nnullable = true",
    "type = \"asset\"",
];

fn schema() -> Schema {
    let mut src = String::from("[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\n");
    for c in 1..COLUMNS {
        src.push_str(&format!(
            "[[column]]\nname = \"c{c}\"\n{}\n",
            TYPES[c % TYPES.len()]
        ));
    }
    Schema::from_toml(&src).unwrap()
}

fn value(ty: usize, r: u32, c: usize) -> Option<InputValue> {
    let x = r.wrapping_mul(2_654_435_761).wrapping_add(c as u32);
    Some(match ty {
        0 => (x % 256).into(),
        1 => (i64::from(x % 10_000) - 5000).into(),
        2 => x.into(),
        3 => (i64::from(x) * -3).into(),
        4 => (x as f32 * 0.5).into(),
        5 => f64::from(x % 1_000_000).into(),
        6 => x.is_multiple_of(2).into(),
        7 => format!("name {}", x % 5000).into(),
        8 => ["a", "b", "c", "d", "e", "f", "g", "h"][x as usize % 8].into(),
        9 => vec!["a", "c", "h"][..(x as usize % 4)].to_vec().into(),
        10 => format!("item.{}.name", x % 20_000).into(),
        11 => (0..(x % 5) as u16).collect::<Vec<_>>().into(),
        12 => vec![x as i32, -(x as i32 / 2)].into(),
        13 => return (!x.is_multiple_of(3)).then(|| x.into()),
        _ => format!("icons/{}.ktx2", x % 3000).into(),
    })
}

fn build() -> Vec<u8> {
    let schema = schema();
    let mut b = TableBuilder::<()>::new(&schema);
    // Rows pushed in descending key order so the builder has to sort.
    for r in (0..ROWS).rev() {
        let mut row = RowInput::new(());
        row.push("id", r * 7 + 3, None);
        for c in 1..COLUMNS {
            if let Some(v) = value(c % TYPES.len(), r, c) {
                row.push(format!("c{c}"), v, None);
            }
        }
        assert!(b.push_row(row));
    }
    b.finish(&NoResolver).unwrap().into_bytes()
}

#[test]
#[ignore = "timing test: run in release mode with --ignored --nocapture"]
fn t_tbl_03_load_and_lookup_times() {
    let t0 = Instant::now();
    let bytes = build();
    let build_time = t0.elapsed();

    let mut loads = Vec::new();
    for _ in 0..7 {
        let t = Instant::now();
        let table = Table::from_bytes(black_box(&bytes)).unwrap();
        loads.push(t.elapsed());
        black_box(&table);
    }
    loads.sort();
    let median_load = loads[loads.len() / 2];

    let table = Table::from_bytes(&bytes).unwrap();
    assert_eq!(table.len(), ROWS as usize);
    assert_eq!(table.schema().columns().len(), COLUMNS);
    const LOOKUPS: u32 = 2_000_000;
    let mut s = 0x9e37_79b9u32;
    let keys: Vec<u32> = (0..LOOKUPS)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            // Mostly hits, some misses.
            (s % ROWS) * 7 + 3 + u32::from(s.is_multiple_of(16))
        })
        .collect();
    let t = Instant::now();
    let mut found = 0usize;
    for k in &keys {
        if table.find(black_box(*k)).is_some() {
            found += 1;
        }
    }
    let lookup_total = t.elapsed();
    let per_lookup = lookup_total / LOOKUPS;
    assert!(found > 0);

    println!("T-TBL-03 (provisional, reference hardware undefined: spec#4)");
    println!("  table: {ROWS} rows x {COLUMNS} columns, {} bytes", bytes.len());
    println!("  build (not a TBL-031 target): {build_time:?}");
    println!(
        "  load:   min {:?}, median {:?}, max {:?} (target < 50 ms)",
        loads[0],
        median_load,
        loads[loads.len() - 1]
    );
    println!(
        "  lookup: {per_lookup:?} per lookup over {LOOKUPS} random keys, {:.1} ns (target < 1 us)",
        lookup_total.as_nanos() as f64 / f64::from(LOOKUPS)
    );

    if cfg!(debug_assertions) {
        println!("  debug build: timings not asserted");
    } else {
        assert!(
            median_load < Duration::from_millis(50),
            "load took {median_load:?}"
        );
        assert!(
            per_lookup < Duration::from_micros(1),
            "lookup took {per_lookup:?}"
        );
    }
}
