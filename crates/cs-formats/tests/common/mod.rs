//! Shared helpers for the table tests: a schema with every column type, value strategies and conversions.
#![allow(dead_code)]

use cs_formats::table::{
    BuiltTable, InputValue, NoResolver, RowInput, Schema, Table, TableBuilder, Value, ids,
};
use proptest::prelude::*;

/// A schema with every column type of TBL-002 and every attribute of TBL-003.
pub const EVERY_TYPE_SCHEMA: &str = r#"
# Every column type (TBL-002) and attribute (TBL-003).
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "b"
type = "bool"

[[column]]
name = "v_i8"
type = "i8"

[[column]]
name = "v_i16"
type = "i16"
min = -1000
max = 1000

[[column]]
name = "v_i32"
type = "i32"

[[column]]
name = "v_i64"
type = "i64"

[[column]]
name = "v_u8"
type = "u8"

[[column]]
name = "v_u16"
type = "u16"

[[column]]
name = "v_u32"
type = "u32"

[[column]]
name = "v_u64"
type = "u64"

[[column]]
name = "v_f32"
type = "f32"

[[column]]
name = "v_f64"
type = "f64"
min = -1000000.0
max = 1000000

[[column]]
name = "s"
type = "string"
max_len = 32

[[column]]
name = "t"
type = "text"

[[column]]
name = "a"
type = "asset"
kinds = ["texture", "mesh"]

[[column]]
name = "r"
type = "ref"
table = "items"

[[column]]
name = "rs"
type = "ref"
table = "names"
key_type = "string"

[[column]]
name = "e"
type = "enum"
values = ["a", "b", "c"]

[[column]]
name = "fl"
type = "flags"
values = ["x", "y", "z"]

[[column]]
name = "arr"
type = "array<u16, 3>"

[[column]]
name = "lst"
type = "list<string>"
max_items = 4
max_len = 5

[[column]]
name = "pct"
type = "list<f32>"
min = 0
max = 1
max_items = 3

[[column]]
name = "opt"
type = "i32"
nullable = true

[[column]]
name = "dflt"
type = "u8"
default = 7

[[column]]
name = "opt_list"
type = "list<enum>"
values = ["p", "q"]
nullable = true
"#;

pub fn every_type_schema() -> Schema {
    Schema::from_toml(EVERY_TYPE_SCHEMA).expect("every-type schema is valid")
}

/// Builds a table from (column, value) rows, failing the test on any error.
pub fn build(schema: &Schema, rows: &[Vec<(&str, InputValue)>]) -> BuiltTable<usize> {
    let mut b = TableBuilder::<usize>::new(schema);
    for (i, row) in rows.iter().enumerate() {
        let mut r = RowInput::new(i);
        for (c, v) in row {
            r.push(*c, v.clone(), None);
        }
        b.push_row(r);
    }
    match b.finish(&NoResolver) {
        Ok(t) => t,
        Err(e) => panic!("build failed: {e:?}"),
    }
}

pub fn load(bytes: &[u8]) -> Table {
    Table::from_bytes(bytes).expect("table loads")
}

/// Converts a read value back to the input form, for comparisons.
pub fn to_input(v: &Value<'_>) -> InputValue {
    if let Some(fields) = v.record_fields() {
        return InputValue::record(
            fields
                .map(|(name, value)| (name.to_owned(), to_input(value)))
                .collect(),
        );
    }
    match v {
        Value::Null => InputValue::Null,
        Value::Bool(b) => InputValue::Bool(*b),
        Value::Int(i) => InputValue::Int(i128::from(*i)),
        Value::UInt(u) => InputValue::Int(i128::from(*u)),
        Value::F32(f) => InputValue::Float(f64::from(*f)),
        Value::F64(f) => InputValue::Float(*f),
        Value::Str(s) | Value::Text(s) | Value::Asset(s) => InputValue::Str((*s).to_owned()),
        Value::Enum { name, .. } => InputValue::Str((*name).to_owned()),
        Value::Flags(f) => InputValue::List(f.names().map(|n| InputValue::Str(n.to_owned())).collect()),
        Value::List(items) => InputValue::List(items.iter().map(to_input).collect()),
    }
}

pub fn text_id() -> impl Strategy<Value = String> {
    "[a-z0-9_]{1,8}(\\.[a-z0-9_]{1,8}){0,3}"
}

pub fn asset_id() -> impl Strategy<Value = String> {
    "[a-z0-9_]{1,8}(/[a-z0-9_.-]{1,8}){0,2}".prop_filter("valid asset ID", |s| ids::is_valid_asset_id(s))
}

fn f32_value(lo: f32, hi: f32) -> BoxedStrategy<InputValue> {
    (lo..=hi).prop_map(|f| InputValue::Float(f64::from(f))).boxed()
}

/// Cells of a row: (column, value).
pub type Cells = Vec<(&'static str, InputValue)>;
/// A row to push and the values it must read back as.
pub type RowCase = (Cells, Cells);

/// One row of the every-type schema with key `id`, plus the value each column must read back as.
pub fn every_type_row(id: u32) -> impl Strategy<Value = RowCase> {
    let part1 = (
        any::<bool>(),
        any::<i8>(),
        -1000i16..=1000,
        any::<i32>(),
        any::<i64>(),
        any::<u8>(),
        any::<u16>(),
        any::<u32>(),
        any::<u64>(),
        f32_value(-1e30, 1e30),
        -1e6f64..=1e6,
        "\\PC{0,8}",
    );
    let part2 = (
        text_id(),
        asset_id(),
        any::<u32>(),
        "[a-z]{0,6}",
        prop::sample::select(vec!["a", "b", "c"]),
        prop::sample::subsequence(vec!["x", "y", "z"], 0..=3),
        any::<[u16; 3]>(),
        prop::collection::vec("[a-z]{0,5}", 0..=4),
        prop::collection::vec(f32_value(0.0, 1.0), 0..=3),
        prop::option::of(any::<i32>()),
        prop::option::of(any::<u8>()),
        prop::option::of(prop::collection::vec(prop::sample::select(vec!["p", "q"]), 0..=3)),
    );
    (part1, part2, any::<bool>()).prop_map(move |(p1, p2, explicit_null)| {
        let (b, i8v, i16v, i32v, i64v, u8v, u16v, u32v, u64v, f32v, f64v, s) = p1;
        let (t, a, r, rs, e, fl, arr, lst, pct, opt, dflt, opt_list) = p2;
        let mut input: Vec<(&'static str, InputValue)> = vec![
            ("id", id.into()),
            ("b", b.into()),
            ("v_i8", i8v.into()),
            ("v_i16", i16v.into()),
            ("v_i32", i32v.into()),
            ("v_i64", i64v.into()),
            ("v_u8", u8v.into()),
            ("v_u16", u16v.into()),
            ("v_u32", u32v.into()),
            ("v_u64", u64v.into()),
            ("v_f32", f32v),
            ("v_f64", f64v.into()),
            ("s", s.into()),
            ("t", t.into()),
            ("a", a.into()),
            ("r", r.into()),
            ("rs", rs.into()),
            ("e", e.into()),
            ("fl", fl.into_iter().collect::<Vec<_>>().into()),
            ("arr", arr.to_vec().into()),
            ("lst", lst.into()),
            ("pct", InputValue::List(pct)),
        ];
        let mut expected = input.clone();
        match opt {
            Some(v) => {
                input.push(("opt", v.into()));
                expected.push(("opt", v.into()));
            }
            None => {
                if explicit_null {
                    input.push(("opt", InputValue::Null));
                }
                expected.push(("opt", InputValue::Null));
            }
        }
        match dflt {
            Some(v) => {
                input.push(("dflt", v.into()));
                expected.push(("dflt", v.into()));
            }
            None => expected.push(("dflt", 7u8.into())),
        }
        match opt_list {
            Some(v) => {
                let v: InputValue = v.into();
                input.push(("opt_list", v.clone()));
                expected.push(("opt_list", v));
            }
            None => expected.push(("opt_list", InputValue::Null)),
        }
        (input, expected)
    })
}

/// Rows of the every-type schema with unique keys, each with its expected read-back values.
pub fn every_type_rows(max: usize) -> impl Strategy<Value = Vec<RowCase>> {
    prop::collection::btree_set(any::<u32>(), 0..max)
        .prop_flat_map(|keys| keys.into_iter().map(every_type_row).collect::<Vec<_>>())
}
