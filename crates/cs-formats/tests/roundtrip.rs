//! Round trips through the builder, writer and reader for every column type (TBL-002, TBL-003, TBL-030),
//! and determinism (T-TBL-04, TBL-032).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use cs_formats::table::{
    ColumnDef, ColumnType, FloatType, InputValue, IntType, KeyRef, KeyType, NoResolver, RowInput, ScalarType,
    Schema, Table, TableBuilder, Value, validate,
};
use proptest::prelude::*;

fn check_table(table: &Table, rows: &[RowCase]) {
    assert_eq!(table.len(), rows.len());
    for (_, expected) in rows {
        let Some(InputValue::Int(id)) = expected.iter().find(|(c, _)| *c == "id").map(|(_, v)| v.clone())
        else {
            panic!("row without id");
        };
        let id = u32::try_from(id).unwrap();
        let row = table.get(id).unwrap_or_else(|| panic!("key {id} not found"));
        for (col, want) in expected {
            let got = row.get(col).unwrap_or_else(|| panic!("no column {col}"));
            assert_eq!(&to_input(&got), want, "row {id}, column {col}");
        }
    }
    // Rows are in key order.
    let keys: Vec<_> = table.rows().map(|r| r.key()).collect();
    assert!(keys.windows(2).all(|w| w[0] < w[1]));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every column type, nulls, defaults, empty lists: values read back as written.
    #[test]
    fn every_type_round_trips(rows in every_type_rows(24)) {
        let schema = every_type_schema();
        let input: Vec<Vec<(&str, InputValue)>> = rows.iter().map(|(i, _)| i.clone()).collect();
        let built = build(&schema, &input);
        let table = load(built.bytes());
        check_table(&table, &rows);
        prop_assert_eq!(validate(built.bytes()).unwrap().rows, rows.len());
    }

    /// T-TBL-04: the same rows in another order compile to identical bytes.
    #[test]
    fn t_tbl_04_order_independent(rows in every_type_rows(24), seed in any::<u64>()) {
        let schema = every_type_schema();
        let input: Vec<Vec<(&str, InputValue)>> = rows.iter().map(|(i, _)| i.clone()).collect();
        let a = build(&schema, &input).into_bytes();
        let b = build(&schema, &input).into_bytes();
        prop_assert_eq!(&a, &b);
        // A deterministic shuffle, and cells within each row in reverse order.
        let mut shuffled = input.clone();
        let mut s = seed | 1;
        for i in (1..shuffled.len()).rev() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            shuffled.swap(i, usize::try_from(s % (i as u64 + 1)).unwrap());
        }
        for row in &mut shuffled {
            row.reverse();
        }
        let c = build(&schema, &shuffled).into_bytes();
        prop_assert_eq!(&a, &c);
    }
}

/// Every scalar type as an `array` and a `list` item, with random values.
fn item_types() -> Vec<(&'static str, ScalarType, BoxedStrategy<InputValue>)> {
    let int = |t: IntType| ScalarType::int(t);
    vec![
        (
            "bool",
            ScalarType::Bool,
            any::<bool>().prop_map(InputValue::from).boxed(),
        ),
        (
            "i8",
            int(IntType::I8),
            any::<i8>().prop_map(InputValue::from).boxed(),
        ),
        (
            "i16",
            int(IntType::I16),
            any::<i16>().prop_map(InputValue::from).boxed(),
        ),
        (
            "i32",
            int(IntType::I32),
            any::<i32>().prop_map(InputValue::from).boxed(),
        ),
        (
            "i64",
            int(IntType::I64),
            any::<i64>().prop_map(InputValue::from).boxed(),
        ),
        (
            "u8",
            int(IntType::U8),
            any::<u8>().prop_map(InputValue::from).boxed(),
        ),
        (
            "u16",
            int(IntType::U16),
            any::<u16>().prop_map(InputValue::from).boxed(),
        ),
        (
            "u32",
            int(IntType::U32),
            any::<u32>().prop_map(InputValue::from).boxed(),
        ),
        (
            "u64",
            int(IntType::U64),
            any::<u64>().prop_map(InputValue::from).boxed(),
        ),
        (
            "f32",
            ScalarType::float(FloatType::F32),
            prop::num::f32::NORMAL.prop_map(InputValue::from).boxed(),
        ),
        (
            "f64",
            ScalarType::float(FloatType::F64),
            prop::num::f64::NORMAL.prop_map(InputValue::from).boxed(),
        ),
        (
            "string",
            ScalarType::string(),
            "\\PC{0,20}".prop_map(InputValue::from).boxed(),
        ),
        (
            "text",
            ScalarType::Text,
            text_id().prop_map(InputValue::from).boxed(),
        ),
        (
            "asset",
            ScalarType::asset(),
            asset_id().prop_map(InputValue::from).boxed(),
        ),
        (
            "ref_u32",
            ScalarType::reference("other", KeyType::U32),
            any::<u32>().prop_map(InputValue::from).boxed(),
        ),
        (
            "ref_i32",
            ScalarType::reference("other", KeyType::I32),
            any::<i32>().prop_map(InputValue::from).boxed(),
        ),
        (
            "ref_u64",
            ScalarType::reference("other", KeyType::U64),
            any::<u64>().prop_map(InputValue::from).boxed(),
        ),
        (
            "ref_str",
            ScalarType::reference("other", KeyType::String),
            "[a-z]{0,6}".prop_map(InputValue::from).boxed(),
        ),
        (
            "enum",
            ScalarType::enumeration(&["one", "two", "three"]),
            prop::sample::select(vec!["one", "two", "three"])
                .prop_map(InputValue::from)
                .boxed(),
        ),
        (
            "flags",
            ScalarType::flags(&["f0", "f1", "f2", "f3"]),
            prop::sample::subsequence(vec!["f0", "f1", "f2", "f3"], 0..=4)
                .prop_map(InputValue::from)
                .boxed(),
        ),
    ]
}

fn container_schema() -> Schema {
    let mut cols = vec![ColumnDef::scalar("id", ScalarType::int(IntType::I32)).key()];
    for (name, ty, _) in item_types() {
        cols.push(ColumnDef::new(
            &format!("arr_{name}"),
            ColumnType::Array {
                item: ty.clone(),
                len: 2,
            },
        ));
        cols.push(ColumnDef::new(
            &format!("list_{name}"),
            ColumnType::List {
                item: ty.clone(),
                max_items: 3,
            },
        ));
        cols.push(ColumnDef::new(&format!("opt_{name}"), ColumnType::list(ty)).nullable());
    }
    Schema::new(cols).unwrap()
}

type Rows = Vec<Vec<(String, InputValue)>>;

fn container_rows() -> impl Strategy<Value = Rows> {
    prop::collection::btree_set(any::<i32>(), 0..12).prop_flat_map(|keys| {
        keys.into_iter()
            .map(|k| {
                let cells: Vec<BoxedStrategy<(String, InputValue)>> = item_types()
                    .into_iter()
                    .flat_map(|(name, _, s)| {
                        let arr = prop::collection::vec(s.clone(), 2..=2)
                            .prop_map(move |v| (format!("arr_{name}"), InputValue::List(v)))
                            .boxed();
                        let list = prop::collection::vec(s.clone(), 0..=3)
                            .prop_map(move |v| (format!("list_{name}"), InputValue::List(v)))
                            .boxed();
                        let opt = prop::option::of(prop::collection::vec(s, 0..=2))
                            .prop_map(move |v| {
                                (
                                    format!("opt_{name}"),
                                    v.map_or(InputValue::Null, InputValue::List),
                                )
                            })
                            .boxed();
                        [arr, list, opt]
                    })
                    .collect();
                cells.prop_map(move |mut c| {
                    c.insert(0, ("id".to_owned(), k.into()));
                    c
                })
            })
            .collect::<Vec<_>>()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Arrays and lists of every scalar type, including empty and null lists.
    #[test]
    fn arrays_and_lists_round_trip(rows in container_rows()) {
        let schema = container_schema();
        let mut b = TableBuilder::<()>::new(&schema);
        for row in &rows {
            let mut r = RowInput::new(());
            for (c, v) in row {
                r.push(c.as_str(), v.clone(), None);
            }
            prop_assert!(b.push_row(r), "{:?}", b.errors());
        }
        let built = b.finish(&NoResolver).unwrap();
        let table = load(built.bytes());
        prop_assert_eq!(table.len(), rows.len());
        for row in &rows {
            let InputValue::Int(k) = row[0].1 else { unreachable!() };
            let r = table.get(KeyRef::I32(i32::try_from(k).unwrap())).unwrap();
            for (c, v) in row {
                let got = to_input(&r.get(c).unwrap());
                // f64 values of f32 columns read back exactly because the inputs are f32 values.
                prop_assert_eq!(&got, v, "column {}", c);
            }
        }
    }
}

#[test]
fn empty_table_round_trips() {
    let schema = every_type_schema();
    let built = build(&schema, &[]);
    let table = load(built.bytes());
    assert_eq!(table.len(), 0);
    assert!(table.is_empty());
    assert_eq!(table.find(0u32), None);
    assert_eq!(table.rows().count(), 0);
}

/// Values at the limits: max-length strings, full lists, extreme integers, every flag set, a large enum.
#[test]
fn max_size_values_round_trip() {
    let names: Vec<String> = (0..64).map(|i| format!("f{i}")).collect();
    let enum_names: Vec<String> = (0..1000).map(|i| format!("e{i}")).collect();
    let schema = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::String { max_len: 300 }).key(),
        ColumnDef::scalar("s", ScalarType::String { max_len: 300 }),
        ColumnDef::new(
            "l",
            ColumnType::List {
                item: ScalarType::int(IntType::U64),
                max_items: 1000,
            },
        ),
        ColumnDef::scalar("i", ScalarType::int(IntType::I64)),
        ColumnDef::scalar("u", ScalarType::int(IntType::U64)),
        ColumnDef::scalar(
            "fl",
            ScalarType::Flags {
                values: names.clone(),
            },
        ),
        ColumnDef::scalar(
            "e",
            ScalarType::Enum {
                values: enum_names.clone(),
            },
        ),
        ColumnDef::scalar("f", ScalarType::float(FloatType::F64)),
        ColumnDef::scalar("g", ScalarType::float(FloatType::F32)),
    ])
    .unwrap();
    let long = "\u{e9}".repeat(150); // 300 bytes
    let rows = vec![
        vec![
            ("id", InputValue::from(long.clone())),
            ("s", long.clone().into()),
            ("l", vec![u64::MAX; 1000].into()),
            ("i", i64::MIN.into()),
            ("u", u64::MAX.into()),
            ("fl", names.iter().map(String::as_str).collect::<Vec<_>>().into()),
            ("e", "e999".into()),
            ("f", f64::MAX.into()),
            ("g", f32::MIN.into()),
        ],
        vec![
            ("id", "".into()),
            ("s", "".into()),
            ("l", InputValue::List(vec![])),
            ("i", i64::MAX.into()),
            ("u", 0u64.into()),
            ("fl", InputValue::List(vec![])),
            ("e", "e0".into()),
            ("f", f64::MIN_POSITIVE.into()),
            ("g", (-0.0f32).into()),
        ],
    ];
    let built = build(&schema, &rows);
    let table = load(built.bytes());
    let r = table.get(long.as_str()).unwrap();
    assert_eq!(r.get("s"), Some(Value::Str(&long)));
    assert_eq!(
        to_input(&r.get("l").unwrap()),
        InputValue::from(vec![u64::MAX; 1000])
    );
    assert_eq!(r.get("i"), Some(Value::Int(i64::MIN)));
    assert_eq!(r.get("u"), Some(Value::UInt(u64::MAX)));
    let Some(Value::Flags(f)) = r.get("fl") else {
        panic!()
    };
    assert_eq!(f.bits(), u64::MAX);
    assert!(f.contains("f63"));
    assert_eq!(
        r.get("e"),
        Some(Value::Enum {
            index: 999,
            name: "e999"
        })
    );
    assert_eq!(r.get("f"), Some(Value::F64(f64::MAX)));
    assert_eq!(r.get("g"), Some(Value::F32(f32::MIN)));
    let r = table.get("").unwrap();
    assert_eq!(r.index(), 0);
    assert_eq!(to_input(&r.get("l").unwrap()), InputValue::List(vec![]));
    assert_eq!(r.get("e"), Some(Value::Enum { index: 0, name: "e0" }));
    assert_eq!(table.find("missing"), None);
    assert_eq!(
        table.find(5u32),
        None,
        "an integer key finds nothing in a string-keyed table"
    );
}

#[test]
fn integer_key_types_look_up() {
    for (key_ty, keys) in [
        (IntType::U32, vec![0i128, 5, i128::from(u32::MAX)]),
        (
            IntType::I32,
            vec![i128::from(i32::MIN), -1, 0, i128::from(i32::MAX)],
        ),
        (IntType::U64, vec![0, 1 << 40, i128::from(u64::MAX)]),
    ] {
        let schema = Schema::new(vec![
            ColumnDef::scalar("k", ScalarType::int(key_ty)).key(),
            ColumnDef::scalar("n", ScalarType::int(IntType::U32)),
        ])
        .unwrap();
        let rows: Vec<Vec<(&str, InputValue)>> = keys
            .iter()
            .rev()
            .enumerate()
            .map(|(i, k)| {
                vec![
                    ("k", InputValue::Int(*k)),
                    ("n", u32::try_from(i).unwrap().into()),
                ]
            })
            .collect();
        let table = load(build(&schema, &rows).bytes());
        for (i, k) in keys.iter().enumerate() {
            let found = match key_ty {
                IntType::U32 => table.find(u32::try_from(*k).unwrap()),
                IntType::I32 => table.find(i32::try_from(*k).unwrap()),
                _ => table.find(u64::try_from(*k).unwrap()),
            };
            assert_eq!(found, Some(i), "{key_ty:?} key {k}");
        }
        assert_eq!(table.find("x"), None);
    }
    // Integer keys convert to the table's key type when they fit.
    let schema = Schema::new(vec![ColumnDef::scalar("k", ScalarType::int(IntType::U64)).key()]).unwrap();
    let table = load(build(&schema, &[vec![("k", 7u64.into())]]).bytes());
    assert_eq!(table.find(7u32), Some(0));
    assert_eq!(table.find(7i32), Some(0));
    assert_eq!(table.find(-7i32), None);
}
