//! T-TBL-03 / T-ARCH-09: the compiled-table reader must never panic (ARCH-121).
//!
//! Each input is tried twice: as a whole compiled table, and as a list of byte patches applied to a valid
//! table built here, so that mutations reach deep into the structure without a committed corpus.
#![no_main]

use std::sync::OnceLock;

use cs_formats::table::{InputValue, NoResolver, RowInput, Schema, Table, TableBuilder, validate};
use libfuzzer_sys::fuzz_target;

const SCHEMA: &str = r#"
key = ["id", "b"]
[[column]]
name = "id"
type = "string"
[[column]]
name = "n"
type = "i16"
min = -100
max = 100
[[column]]
name = "f"
type = "f32"
nullable = true
[[column]]
name = "t"
type = "text"
[[column]]
name = "a"
type = "asset"
[[column]]
name = "e"
type = "enum"
values = ["x", "y"]
[[column]]
name = "fl"
type = "flags"
values = ["p", "q", "r"]
[[column]]
name = "arr"
type = "array<u8, 2>"
[[column]]
name = "l"
type = "list<ref>"
table = "other"
max_items = 3
nullable = true
[[column]]
name = "b"
type = "bool"
[[column]]
name = "records"
type = "list<record>"
max_items = 3
fields = [
    { name = "name", type = "string", nullable = true },
    { name = "numbers", type = "list<u32>", default = [] },
]
"#;

fn seed() -> &'static [u8] {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let schema = Schema::from_toml(SCHEMA).expect("schema");
        let mut b = TableBuilder::<()>::new(&schema);
        for i in 0..6i32 {
            let mut r = RowInput::new(())
                .with("id", format!("k{}", i / 2))
                .with("n", i * 10 - 30)
                .with("t", format!("s.{i}"))
                .with("a", format!("x/{i}.bin"))
                .with("e", if i % 2 == 0 { "x" } else { "y" })
                .with("fl", vec!["p", "r"])
                .with("arr", vec![i as u8, 2])
                .with("b", i % 2 == 0)
                .with(
                    "records",
                    vec![
                        InputValue::record(vec![
                            ("name".to_owned(), InputValue::from("shared")),
                            ("numbers".to_owned(), InputValue::from(vec![1u32, 3])),
                        ]),
                        InputValue::record(Vec::new()),
                    ],
                );
            if i % 2 == 1 {
                r = r
                    .with("f", i as f32 / 3.0)
                    .with("l", (0..(i as u32 % 4)).collect::<Vec<_>>());
            } else {
                r = r.with("l", InputValue::Null);
            }
            b.push_row(r);
        }
        b.finish(&NoResolver).expect("seed table").into_bytes()
    })
}

fn exercise(bytes: &[u8]) {
    let ok = validate(bytes).is_ok();
    match Table::from_bytes(bytes) {
        Ok(t) => {
            assert!(ok, "validate and from_bytes disagree");
            for row in t.rows() {
                let key = row.key();
                assert_eq!(t.find(key), Some(row.index()), "lookup by key must find the row");
                for c in 0..t.schema().columns().len() {
                    let _ = row.value(c);
                }
            }
            let _ = format!("{t:?}");
        }
        Err(e) => {
            assert!(!ok, "validate and from_bytes disagree");
            let _ = e.to_string();
        }
    }
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    let mut patched = seed().to_vec();
    for p in data.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([p[0], p[1]])) % patched.len();
        patched[at] ^= p[2];
    }
    if data.len() % 3 == 1 {
        patched.truncate(patched.len().saturating_sub(usize::from(data[0])));
    }
    exercise(&patched);
});
