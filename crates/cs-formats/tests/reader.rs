//! The compiled-table reader: rejection of truncated, oversized and damaged input (TBL-030, ARCH-121), the
//! schema-hash check at load (TBL-012), typed and by-name access (TBL-040).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use cs_formats::table::{
    BindError, Elems, ElemsView, EnumIndex, FlagBits, HEADER_SIZE, InputValue, Nullable, ReadOptions, Schema,
    Str, Table, TableError, Value, validate, validate_with,
};
use proptest::prelude::*;

const ITEMS: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "name"
type = "string"

[[column]]
name = "label"
type = "text"

[[column]]
name = "price"
type = "u32"
nullable = true

[[column]]
name = "class"
type = "enum"
values = ["warrior", "mage", "priest"]

[[column]]
name = "tags"
type = "list<enum>"
values = ["rare", "bound", "quest"]

[[column]]
name = "flags"
type = "flags"
values = ["a", "b", "c"]

[[column]]
name = "pos"
type = "array<f32, 3>"

[[column]]
name = "icon"
type = "asset"
nullable = true

[[column]]
name = "weight"
type = "f64"
"#;

fn items() -> (Schema, Vec<u8>) {
    let schema = Schema::from_toml(ITEMS).unwrap();
    let rows: Vec<Vec<(&str, InputValue)>> = (0..20u32)
        .map(|i| {
            let mut r = vec![
                ("id", InputValue::from(i * 3)),
                ("name", format!("item {}", i % 7).into()),
                ("label", format!("item.{i}.name").into()),
                ("class", ["warrior", "mage", "priest"][i as usize % 3].into()),
                (
                    "tags",
                    ["rare", "bound", "quest"][..(i as usize % 4)].to_vec().into(),
                ),
                ("flags", if i % 2 == 0 { vec!["a", "c"] } else { vec![] }.into()),
                ("pos", vec![i as f32, -1.5, 0.25].into()),
                ("weight", (f64::from(i) * 0.5).into()),
            ];
            if i % 3 != 0 {
                r.push(("price", (i * 100).into()));
            }
            if i % 4 == 0 {
                r.push(("icon", format!("icons/{i}.ktx2").into()));
            }
            r
        })
        .collect();
    let bytes = build(&schema, &rows).into_bytes();
    (schema, bytes)
}

/// Reads every value of every row, through every API, to prove access cannot panic.
fn touch_everything(t: &Table) {
    for row in t.rows() {
        let _ = row.key();
        let _ = format!("{row:?}");
        for c in 0..t.schema().columns().len() {
            let _ = row.value(c);
        }
        let _ = t.find(row.key());
    }
    let _ = t.value(t.len(), 0);
    let _ = t.value(0, t.schema().columns().len());
}

#[test]
fn t_tbl_03_truncated_input_is_rejected() {
    let (_, bytes) = items();
    for n in 0..bytes.len() {
        let r = Table::from_bytes(&bytes[..n]);
        assert!(r.is_err(), "prefix of {n} bytes accepted");
        if (8..HEADER_SIZE).contains(&n) {
            assert_eq!(r.unwrap_err(), TableError::Truncated("shorter than the header"));
        }
    }
    assert!(matches!(
        Table::from_bytes(&bytes[..bytes.len() - 1]),
        Err(TableError::Truncated(_))
    ));
    assert_eq!(
        Table::from_bytes(b"NOTATABLE......").unwrap_err(),
        TableError::BadMagic
    );
}

#[test]
fn t_tbl_03_oversized_input_is_rejected() {
    let (_, bytes) = items();
    let opts = ReadOptions {
        max_bytes: bytes.len() - 1,
        ..Default::default()
    };
    assert_eq!(
        Table::from_bytes_with(&bytes, &opts).unwrap_err(),
        TableError::TooLarge {
            len: bytes.len(),
            max: bytes.len() - 1
        }
    );
    assert!(validate_with(&bytes, &opts).is_err());
    let mut longer = bytes.clone();
    longer.extend_from_slice(&[0; 8]);
    assert!(matches!(
        Table::from_bytes(&longer),
        Err(TableError::Malformed(_))
    ));
    // A header claiming a huge row count is refused, not allocated.
    let mut big = bytes.clone();
    big[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Table::from_bytes(&big).is_err());
}

#[test]
fn t_tbl_02_schema_mismatch_is_refused_at_load() {
    let (schema, bytes) = items();
    let t = Table::from_bytes_expecting(&bytes, &schema).unwrap();
    assert_eq!(t.schema_hash(), schema.hash());
    let newer = Schema::from_toml(&format!(
        "{ITEMS}\n[[column]]\nname = \"extra\"\ntype = \"u8\"\ndefault = 0\n"
    ))
    .unwrap();
    assert_eq!(
        Table::from_bytes_expecting(&bytes, &newer).unwrap_err(),
        TableError::SchemaMismatch {
            expected: newer.hash(),
            found: schema.hash()
        }
    );
    // A header hash that does not match the column directory is corruption.
    let mut bad = bytes.clone();
    bad[24] ^= 1;
    assert_eq!(Table::from_bytes(&bad).unwrap_err(), TableError::HashMismatch);
}

#[test]
fn validate_reports_summary() {
    let (schema, bytes) = items();
    let info = validate(&bytes).unwrap();
    assert_eq!(info.rows, 20);
    assert_eq!(info.columns, 10);
    assert_eq!(info.schema_hash, schema.hash());
    assert_eq!(info.format_version, 1);
}

#[test]
fn damaged_bytes_never_panic() {
    let (_, bytes) = items();
    let mut accepted = 0;
    for i in 0..bytes.len() {
        for x in [0x01u8, 0x02, 0x10, 0x80, 0xff] {
            let mut b = bytes.clone();
            b[i] ^= x;
            if let Ok(t) = Table::from_bytes(&b) {
                accepted += 1;
                touch_everything(&t);
            }
        }
    }
    // Flips in stored values that stay valid (numbers, flags within range) are accepted; structure is not.
    assert!(accepted > 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn random_bytes_never_panic(data in prop::collection::vec(any::<u8>(), 0..600)) {
        let mut bytes = data;
        // Half the time start from a valid header so the parser gets further.
        if bytes.len() > 8 && bytes[0] & 1 == 0 {
            bytes[..8].copy_from_slice(b"CSTABLE\0");
        }
        if let Ok(t) = Table::from_bytes(&bytes) {
            touch_everything(&t);
        }
    }

    #[test]
    fn random_splices_never_panic(at in 0usize..2000, len in 0usize..64, fill in any::<u8>()) {
        let (_, mut bytes) = items();
        let at = at % bytes.len();
        let end = (at + len).min(bytes.len());
        for b in &mut bytes[at..end] {
            *b = fill;
        }
        if let Ok(t) = Table::from_bytes(&bytes) {
            touch_everything(&t);
        }
    }
}

#[test]
fn lookup_and_by_name_access() {
    let (_, bytes) = items();
    let t = Table::from_vec(bytes, &ReadOptions::default()).unwrap();
    assert_eq!(t.len(), 20);
    assert_eq!(t.find(9u32), Some(3));
    assert_eq!(t.find(10u32), None);
    assert_eq!(t.find(-3i32), None);
    let r = t.get(9u32).unwrap();
    assert_eq!(r.get("name"), Some(Value::Str("item 3")));
    assert_eq!(r.get("label"), Some(Value::Text("item.3.name")));
    assert_eq!(r.get("price"), Some(Value::Null));
    assert_eq!(
        r.get("class"),
        Some(Value::Enum {
            index: 0,
            name: "warrior"
        })
    );
    assert_eq!(
        r.get("tags"),
        Some(Value::List(vec![
            Value::Enum {
                index: 0,
                name: "rare"
            },
            Value::Enum {
                index: 1,
                name: "bound"
            },
            Value::Enum {
                index: 2,
                name: "quest"
            }
        ]))
    );
    assert_eq!(
        r.get("pos"),
        Some(Value::List(vec![
            Value::F32(3.0),
            Value::F32(-1.5),
            Value::F32(0.25)
        ]))
    );
    assert_eq!(r.get("icon"), Some(Value::Null));
    let r = t.get(12u32).unwrap();
    assert_eq!(r.get("icon"), Some(Value::Asset("icons/4.ktx2")));
    assert_eq!(r.get("price"), Some(Value::UInt(400)));
    let Some(Value::Flags(f)) = r.get("flags") else {
        panic!()
    };
    assert_eq!(f.names().collect::<Vec<_>>(), vec!["a", "c"]);
    assert!(f.contains("c") && !f.contains("b") && !f.contains("zzz"));
    assert_eq!(f.bits(), 0b101);
    assert_eq!(format!("{f:?}"), "{\"a\", \"c\"}");
    assert_eq!(t.value_by_name(0, "weight"), Some(Value::F64(0.0)));
    assert_eq!(t.value_by_name(0, "nope"), None);
    assert!(t.row(20).is_none());
    let keys: Vec<u32> = t
        .rows()
        .map(|r| match r.key() {
            cs_formats::table::KeyRef::U32(k) => k,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(keys, (0..20).map(|i| i * 3).collect::<Vec<_>>());
}

#[test]
fn typed_columns() {
    let (_, bytes) = items();
    let t = Table::from_bytes(&bytes).unwrap();
    let ids = t.column::<u32>("id").unwrap();
    let names = t.column::<Str>("name").unwrap();
    let price = t.column::<Nullable<u32>>("price").unwrap();
    let tags = t.column::<Elems<EnumIndex>>("tags").unwrap();
    let pos = t.column::<Elems<f32>>("pos").unwrap();
    let flags = t.column::<FlagBits>("flags").unwrap();
    let class = t.column::<EnumIndex>("class").unwrap();
    let row = t.find(9u32).unwrap();
    assert_eq!(ids.get(row), Some(9));
    assert_eq!(names.get(row), Some("item 3"));
    assert_eq!(price.get(row), Some(None));
    assert_eq!(price.get(row + 1), Some(Some(400)));
    assert_eq!(tags.get(row).unwrap().iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!(pos.get(row).unwrap().get(1), Some(-1.5));
    assert_eq!(pos.get(row).unwrap().len(), 3);
    assert_eq!(pos.get(row).unwrap().get(3), None);
    assert_eq!(flags.get(row), Some(0));
    assert_eq!(class.get(row), Some(0));
    assert_eq!(ids.get(20), None);
    assert_eq!(ids.iter().count(), 20);
    assert_eq!(ids.iter().sum::<u32>(), (0..20).map(|i| i * 3).sum());

    assert_eq!(
        t.column::<u32>("nope").unwrap_err(),
        BindError::NoColumn("nope".into())
    );
    assert!(matches!(
        t.column::<u64>("id").unwrap_err(),
        BindError::WrongType { .. }
    ));
    assert!(matches!(
        t.column::<Str>("id").unwrap_err(),
        BindError::WrongType { .. }
    ));
    assert!(matches!(
        t.column::<u32>("price").unwrap_err(),
        BindError::Nullability { nullable: true, .. }
    ));
    assert!(matches!(
        t.column::<Nullable<u32>>("id").unwrap_err(),
        BindError::Nullability { nullable: false, .. }
    ));
    assert!(matches!(
        t.column::<Elems<u8>>("tags").unwrap_err(),
        BindError::WrongType { .. }
    ));
    assert!(matches!(
        t.column::<f32>("pos").unwrap_err(),
        BindError::WrongType { .. }
    ));
    assert!(t.column::<Str>("label").is_ok(), "text columns read as strings");
    // Handles read out-of-range rows as zero values, without panicking.
    let h = t.handle::<Elems<f32>>("pos").unwrap();
    assert!(h.read(&t, usize::MAX).is_empty());
    assert_eq!(t.handle::<Str>("name").unwrap().read(&t, usize::MAX), "");
    assert_eq!(
        t.handle::<Nullable<u32>>("price")
            .unwrap()
            .read(&t, usize::MAX / 2),
        Some(0)
    );
    assert!(t.column::<Nullable<Str>>("icon").is_ok());
}

cs_formats::typed_table! {
    /// An engine-defined table bound to a Rust struct (TBL-040).
    pub struct Items => Item {
        /// The key.
        id: u32 = "id",
        name: Str = "name",
        price: Nullable<u32> = "price",
        tags: Elems<EnumIndex> = "tags",
        pos: Elems<f32> = "pos",
        weight: f64 = "weight",
    }
}

cs_formats::typed_table! {
    struct WrongItems => WrongItem {
        id: u32 = "id",
        weight: f32 = "weight",
    }
}

#[test]
fn typed_table_macro_binds_once() {
    let (_, bytes) = items();
    let items = Items::bind(Table::from_bytes(&bytes).unwrap()).unwrap();
    assert_eq!(items.len(), 20);
    assert!(!items.is_empty());
    let it: Item<'_> = items.get(12u32).unwrap();
    assert_eq!(it.id, 12);
    assert_eq!(it.name, "item 4");
    assert_eq!(it.price, Some(400));
    let tags: ElemsView<'_, EnumIndex> = it.tags;
    assert_eq!(tags.iter().collect::<Vec<_>>(), vec![]);
    assert_eq!(it.pos.iter().collect::<Vec<_>>(), vec![4.0, -1.5, 0.25]);
    assert_eq!(it.weight, 2.0);
    assert!(items.get(13u32).is_none());
    assert_eq!(items.row(0).unwrap().id, 0);
    assert!(items.row(20).is_none());
    assert_eq!(items.iter().map(|r| r.id).max(), Some(57));
    // Columns the struct does not name stay readable by name.
    assert_eq!(
        items.table().value_by_name(0, "class"),
        Some(Value::Enum {
            index: 0,
            name: "warrior"
        })
    );

    let err = WrongItems::bind(Table::from_bytes(&bytes).unwrap()).unwrap_err();
    assert_eq!(
        err,
        BindError::WrongType {
            column: "weight".into(),
            expected: "f32",
            found: "f64".into()
        }
    );
    assert_eq!(err.to_string(), "column `weight` has type `f64`, expected f32");
}
