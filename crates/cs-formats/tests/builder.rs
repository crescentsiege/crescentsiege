//! Builder checks: every bad-row kind of TBL-022 that does not need source text (part of T-TBL-01), the
//! resolver hook for `ref` and `asset` values, defaults and nullability (TBL-003).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use cs_formats::table::{
    AssetLookup, BuildError, InputValue, KeyRef, KeyValue, Lookup, NoResolver, RefResolver, RefTarget,
    RowError, RowErrorKind, RowInput, Schema, TableBuilder, Value, ValueErrorKind,
};

/// A source location as `table-sources` might supply it.
#[derive(Debug, Clone, PartialEq)]
struct Loc {
    line: u32,
    col: u32,
}

impl std::fmt::Display for Loc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "items.csv:{}:{}", self.line, self.col)
    }
}

fn at(line: u32, col: u32) -> Loc {
    Loc { line, col }
}

const SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "name"
type = "string"
max_len = 8

[[column]]
name = "level"
type = "u8"
min = 1
max = 60

[[column]]
name = "weight"
type = "f32"
default = 1.5

[[column]]
name = "class"
type = "enum"
values = ["warrior", "mage"]

[[column]]
name = "tags"
type = "flags"
values = ["rare", "bound"]
default = []

[[column]]
name = "slots"
type = "array<u8, 2>"
default = [0, 0]

[[column]]
name = "drops"
type = "list<ref>"
table = "items"
max_items = 2
default = []

[[column]]
name = "label"
type = "text"
nullable = true

[[column]]
name = "icon"
type = "asset"
kinds = ["texture"]
nullable = true

[[column]]
name = "parent"
type = "ref"
table = "items"
nullable = true
"#;

fn schema() -> Schema {
    Schema::from_toml(SCHEMA).unwrap()
}

/// A valid row at `line`, cells at increasing columns.
fn good(id: u32, line: u32) -> RowInput<Loc> {
    RowInput::new(at(line, 1))
        .with_at("id", id, at(line, 1))
        .with_at("name", "sword", at(line, 2))
        .with_at("level", 10u8, at(line, 3))
        .with_at("class", "warrior", at(line, 4))
}

/// Pushes one row after a good one and returns the single error it produces.
fn one_error(row: RowInput<Loc>) -> RowError<Loc> {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2)));
    assert!(!b.push_row(row), "row should be rejected");
    let errors = b.errors().to_vec();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let e = errors.into_iter().next().unwrap();
    assert_eq!(e.row, 1);
    assert_eq!(e.row_location, at(3, 1));
    // finish reports the same error
    let Err(BuildError::Rows(all)) = b.finish(&NoResolver) else {
        panic!("finish should fail")
    };
    assert_eq!(all, vec![e.clone()]);
    e
}

fn replace(row: RowInput<Loc>, column: &str, value: impl Into<InputValue>, loc: Loc) -> RowInput<Loc> {
    let mut row = row;
    row.cells.retain(|c| c.column != column);
    row.push(column, value, Some(loc));
    row
}

#[test]
fn t_tbl_01_unknown_column() {
    let e = one_error(good(2, 3).with_at("colour", "red", at(3, 9)));
    assert_eq!(e.kind, RowErrorKind::UnknownColumn);
    assert_eq!(e.column.as_deref(), Some("colour"));
    assert_eq!(e.location(), &at(3, 9));
    assert_eq!(
        e.to_string(),
        "items.csv:3:9: row 1, column `colour`: unknown column"
    );
}

#[test]
fn t_tbl_01_missing_required_value() {
    let mut row = good(2, 3);
    row.cells.retain(|c| c.column != "level");
    let e = one_error(row);
    assert_eq!(e.kind, RowErrorKind::MissingRequired);
    assert_eq!(e.column.as_deref(), Some("level"));
    assert_eq!(e.cell_location, None);
    assert_eq!(e.location(), &at(3, 1), "falls back to the row location");
}

#[test]
fn t_tbl_01_wrong_type() {
    for (col, v) in [
        ("level", InputValue::Str("ten".into())),
        ("level", InputValue::Float(10.0)),
        ("name", InputValue::Int(5)),
        ("class", InputValue::Bool(true)),
        ("weight", InputValue::Str("x".into())),
        ("tags", InputValue::Str("rare".into())),
        ("slots", InputValue::Int(1)),
        ("drops", InputValue::List(vec![InputValue::Str("x".into())])),
    ] {
        let e = one_error(replace(good(2, 3), col, v.clone(), at(3, 7)));
        assert!(
            matches!(&e.kind, RowErrorKind::Value(v) if matches!(v.kind, ValueErrorKind::WrongType { .. })),
            "{col} = {v:?}: {e:?}"
        );
        assert_eq!(e.column.as_deref(), Some(col));
        assert_eq!(e.location(), &at(3, 7));
    }
}

#[test]
fn t_tbl_01_out_of_range() {
    for (col, v) in [
        ("level", InputValue::Int(0)),
        ("level", InputValue::Int(61)),
        ("level", InputValue::Int(300)),
        ("id", InputValue::Int(-1)),
        ("id", InputValue::Int(1 << 40)),
        ("weight", InputValue::Float(1e39)),
    ] {
        let e = one_error(replace(good(2, 3), col, v.clone(), at(3, 3)));
        assert!(
            matches!(&e.kind, RowErrorKind::Value(v) if matches!(v.kind, ValueErrorKind::OutOfRange { .. })),
            "{col} = {v:?}: {e:?}"
        );
    }
    for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let e = one_error(replace(good(2, 3), "weight", f, at(3, 3)));
        assert!(matches!(&e.kind, RowErrorKind::Value(v) if matches!(v.kind, ValueErrorKind::NotFinite(_))));
    }
}

#[test]
fn t_tbl_01_duplicate_key() {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2)));
    assert!(b.push_row(good(2, 3)));
    assert!(!b.push_row(good(1, 4)));
    let Err(BuildError::Rows(errors)) = b.finish(&NoResolver) else {
        panic!()
    };
    assert_eq!(errors.len(), 1);
    let e = &errors[0];
    assert_eq!(
        e.kind,
        RowErrorKind::DuplicateKey {
            key: KeyValue::U32(1),
            first_row: 0
        }
    );
    assert_eq!(e.row, 2);
    assert_eq!(e.column.as_deref(), Some("id"));
    assert_eq!(e.location(), &at(4, 1));
    assert_eq!(e.related_location, Some(at(2, 1)));
    assert_eq!(
        e.to_string(),
        "items.csv:4:1: row 2, column `id`: duplicate key 1 (first used by row 0) (at items.csv:2:1)"
    );
}

#[test]
fn t_tbl_01_string_over_limit() {
    let e = one_error(replace(good(2, 3), "name", "ninebytes", at(3, 2)));
    assert_eq!(
        e.kind,
        RowErrorKind::Value(cs_formats::table::ValueError {
            item: None,
            kind: ValueErrorKind::StringTooLong { len: 9, max_len: 8 }
        })
    );
    // Exactly at the limit is fine; the limit is in bytes, not characters.
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(replace(good(2, 3), "name", "eightbyt", at(3, 2))));
    assert!(!b.push_row(replace(
        good(3, 4),
        "name",
        "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
        at(4, 2)
    )));
}

struct Items;

impl RefResolver for Items {
    fn table_key(&self, table: &str, key: KeyRef<'_>) -> Lookup {
        match (table, key) {
            ("items", KeyRef::U32(k)) if k < 100 => Lookup::Found,
            ("items", _) => Lookup::Missing,
            _ => Lookup::Unknown,
        }
    }

    fn asset_kind(&self, id: &str) -> AssetLookup<'_> {
        match id {
            "icons/sword.ktx2" => AssetLookup::Found { kind: "texture" },
            "sounds/hit.ogg" => AssetLookup::Found { kind: "sound" },
            "missing/thing" => AssetLookup::Missing,
            _ => AssetLookup::Unknown,
        }
    }
}

#[test]
fn t_tbl_01_missing_ref_via_hook() {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2).with_at("parent", 5u32, at(2, 9))));
    assert!(b.push_row(good(2, 3).with_at("parent", 500u32, at(3, 9))));
    assert!(b.push_row(good(3, 4).with_at("drops", vec![1u32, 200], at(4, 8))));
    let Err(BuildError::Rows(errors)) = b.finish(&Items) else {
        panic!()
    };
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert_eq!(
        errors[0].kind,
        RowErrorKind::MissingRef {
            table: "items".into(),
            key: KeyValue::U32(500),
            item: None
        }
    );
    assert_eq!(errors[0].location(), &at(3, 9));
    assert_eq!(errors[0].column.as_deref(), Some("parent"));
    assert_eq!(
        errors[1].kind,
        RowErrorKind::MissingRef {
            table: "items".into(),
            key: KeyValue::U32(200),
            item: Some(1)
        }
    );
    assert_eq!(errors[1].row, 2);
    assert_eq!(errors[1].location(), &at(4, 8));
}

#[test]
fn closure_resolver_and_unchecked_refs() {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2).with_at("parent", 7u32, at(2, 9))));
    assert!(b.push_row(good(2, 3).with("icon", "icons/axe.ktx2")));
    let resolver = |_: &str, _: KeyRef<'_>| Lookup::Unknown;
    let built = b.finish(&resolver).unwrap();
    let unchecked = built.unchecked();
    assert_eq!(unchecked.len(), 2);
    assert_eq!(unchecked[0].row, 0);
    assert_eq!(unchecked[0].location, at(2, 9));
    assert_eq!(unchecked[0].column, "parent");
    assert_eq!(
        unchecked[0].target,
        RefTarget::Key {
            table: "items".into(),
            key: KeyValue::U32(7)
        }
    );
    assert_eq!(
        unchecked[1].target,
        RefTarget::Asset {
            id: "icons/axe.ktx2".into(),
            kinds: vec!["texture".into()]
        }
    );
    assert_eq!(
        unchecked[1].location,
        at(3, 1),
        "row location when the cell has none"
    );
}

#[test]
fn self_references_are_checked_against_own_rows() {
    let mut b = TableBuilder::new(&schema()).with_name("items");
    assert!(b.push_row(good(1, 2).with("parent", 2u32)));
    assert!(b.push_row(good(2, 3).with_at("parent", 9u32, at(3, 5))));
    let Err(BuildError::Rows(errors)) = b.finish(&NoResolver) else {
        panic!()
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].kind,
        RowErrorKind::MissingRef {
            table: "items".into(),
            key: KeyValue::U32(9),
            item: None
        }
    );

    let mut b = TableBuilder::<()>::new(&schema()).with_name("items");
    let row = |id: u32, parent: u32| {
        RowInput::new(())
            .with("id", id)
            .with("name", "x")
            .with("level", 1u8)
            .with("class", "mage")
            .with("parent", parent)
    };
    assert!(b.push_row(row(1, 2)));
    assert!(b.push_row(row(2, 1)));
    let built = b.finish(&NoResolver).unwrap();
    assert!(built.unchecked().is_empty());
}

#[test]
fn asset_kinds_checked_via_hook() {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2).with("icon", "icons/sword.ktx2")));
    assert!(b.push_row(good(2, 3).with_at("icon", "sounds/hit.ogg", at(3, 6))));
    assert!(b.push_row(good(3, 4).with_at("icon", "missing/thing", at(4, 6))));
    let Err(BuildError::Rows(errors)) = b.finish(&Items) else {
        panic!()
    };
    assert_eq!(errors.len(), 2);
    assert_eq!(
        errors[0].kind,
        RowErrorKind::AssetKindNotAllowed {
            asset: "sounds/hit.ogg".into(),
            kind: "sound".into(),
            allowed: vec!["texture".into()],
            item: None
        }
    );
    assert_eq!(
        errors[1].kind,
        RowErrorKind::MissingAsset {
            asset: "missing/thing".into(),
            item: None
        }
    );
}

#[test]
fn other_bad_values() {
    type Case = (&'static str, InputValue, fn(&ValueErrorKind) -> bool);
    let cases: Vec<Case> = vec![
        ("name", InputValue::Null, |k| {
            matches!(k, ValueErrorKind::NullNotAllowed)
        }),
        ("class", "rogue".into(), |k| {
            matches!(k, ValueErrorKind::UnknownEnumValue { .. })
        }),
        ("tags", vec!["rare", "cursed"].into(), |k| {
            matches!(k, ValueErrorKind::UnknownFlag { .. })
        }),
        ("tags", vec!["rare", "rare"].into(), |k| {
            matches!(k, ValueErrorKind::DuplicateFlag(_))
        }),
        ("slots", vec![1u8].into(), |k| {
            matches!(
                k,
                ValueErrorKind::WrongItemCount {
                    expected: 2,
                    found: 1
                }
            )
        }),
        ("drops", vec![1u32, 2, 3].into(), |k| {
            matches!(k, ValueErrorKind::TooManyItems { max: 2, found: 3 })
        }),
        ("label", "Not.An.Id".into(), |k| {
            matches!(k, ValueErrorKind::InvalidTextId(_))
        }),
        ("icon", "../x".into(), |k| {
            matches!(k, ValueErrorKind::InvalidAssetId(_))
        }),
    ];
    for (col, v, pred) in cases {
        let e = one_error(replace(good(2, 3), col, v.clone(), at(3, 4)));
        match &e.kind {
            RowErrorKind::Value(ve) => assert!(pred(&ve.kind), "{col} = {v:?}: {e:?}"),
            other => panic!("{col} = {v:?}: {other:?}"),
        }
    }
    // Item errors name the item.
    let e = one_error(replace(
        good(2, 3),
        "slots",
        vec![InputValue::Int(1), InputValue::Int(256)],
        at(3, 4),
    ));
    let RowErrorKind::Value(ve) = &e.kind else {
        panic!()
    };
    assert_eq!(ve.item, Some(1));
    // Duplicate columns in one row.
    let e = one_error(good(2, 3).with_at("level", 5u8, at(3, 8)));
    assert_eq!(e.kind, RowErrorKind::DuplicateColumn);
    assert_eq!(e.location(), &at(3, 8));
}

#[test]
fn all_errors_of_a_row_are_reported() {
    let mut b = TableBuilder::new(&schema());
    let row = RowInput::new(at(5, 1))
        .with("id", 1u32)
        .with("level", 0u8)
        .with("bogus", 1u8);
    assert!(!b.push_row(row));
    let kinds: Vec<_> = b
        .errors()
        .iter()
        .map(|e| (e.column.clone().unwrap(), e.kind.clone()))
        .collect();
    assert_eq!(kinds.len(), 4, "{kinds:#?}"); // level out of range, bogus unknown, name and class missing
    assert!(
        kinds
            .iter()
            .any(|(c, k)| c == "bogus" && *k == RowErrorKind::UnknownColumn)
    );
    assert!(
        kinds
            .iter()
            .any(|(c, k)| c == "name" && *k == RowErrorKind::MissingRequired)
    );
    assert!(
        kinds
            .iter()
            .any(|(c, k)| c == "class" && *k == RowErrorKind::MissingRequired)
    );
    assert_eq!(b.row_count(), 0);
}

#[test]
fn defaults_and_nulls_apply() {
    let mut b = TableBuilder::new(&schema());
    assert!(b.push_row(good(1, 2)));
    assert!(b.push_row(good(2, 3).with("label", InputValue::Null).with("weight", 2u8)));
    let built = b.finish(&NoResolver).unwrap();
    let table = load(built.bytes());
    let r = table.get(1u32).unwrap();
    assert_eq!(r.get("weight"), Some(Value::F32(1.5)));
    assert_eq!(to_input(&r.get("slots").unwrap()), InputValue::from(vec![0u8, 0]));
    assert_eq!(to_input(&r.get("tags").unwrap()), InputValue::List(vec![]));
    assert_eq!(r.get("label"), Some(Value::Null));
    assert_eq!(r.get("parent"), Some(Value::Null));
    let r = table.get(2u32).unwrap();
    assert_eq!(
        r.get("weight"),
        Some(Value::F32(2.0)),
        "integers are accepted for float columns"
    );
    assert_eq!(r.get("label"), Some(Value::Null));
    assert_eq!(r.get("nope"), None);
}

#[test]
fn every_type_schema_builds_with_location_type_unit() {
    // The builder also works without locations.
    let schema = every_type_schema();
    let mut b = TableBuilder::<()>::new(&schema);
    assert!(!b.push_row(RowInput::new(()).with("id", 1u32)));
    assert!(!b.errors().is_empty());
}
