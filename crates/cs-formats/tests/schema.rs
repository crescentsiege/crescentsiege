//! Schema model, schema files and the schema hash (TBL-001 to TBL-004, TBL-012).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use cs_formats::table::{
    ColumnDef, ColumnType, FloatType, InputValue, IntType, KeyType, ScalarType, Schema, SchemaError,
};

fn err(src: &str) -> SchemaError {
    Schema::from_toml(src).expect_err("schema should be rejected")
}

const MIN: &str = "[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\n";

#[test]
fn every_type_parses() {
    let s = every_type_schema();
    assert_eq!(s.columns().len(), 25);
    assert_eq!(s.key_index(), 0);
    assert_eq!(s.key_type(), KeyType::U32);
    let col = |n: &str| s.column(n).unwrap().clone();
    assert_eq!(
        col("v_i16").ty,
        ColumnType::Scalar(ScalarType::Int {
            ty: IntType::I16,
            min: Some(-1000),
            max: Some(1000)
        })
    );
    assert_eq!(
        col("v_f64").ty,
        ColumnType::Scalar(ScalarType::Float {
            ty: FloatType::F64,
            min: Some(-1e6),
            max: Some(1e6)
        })
    );
    assert_eq!(
        col("s").ty,
        ColumnType::Scalar(ScalarType::String { max_len: 32 })
    );
    assert_eq!(col("t").ty, ColumnType::Scalar(ScalarType::Text));
    assert_eq!(
        col("a").ty,
        ColumnType::Scalar(ScalarType::Asset {
            kinds: vec!["mesh".into(), "texture".into()]
        }),
        "kinds are sorted"
    );
    assert_eq!(
        col("rs").ty,
        ColumnType::Scalar(ScalarType::reference("names", KeyType::String))
    );
    assert_eq!(
        col("r").ty,
        ColumnType::Scalar(ScalarType::reference("items", KeyType::U32))
    );
    assert_eq!(
        col("arr").ty,
        ColumnType::Array {
            item: ScalarType::int(IntType::U16),
            len: 3
        }
    );
    assert_eq!(
        col("lst").ty,
        ColumnType::List {
            item: ScalarType::String { max_len: 5 },
            max_items: 4
        }
    );
    assert!(col("opt").nullable);
    assert_eq!(col("dflt").default, Some(InputValue::Int(7)));
    assert_eq!(s.column_index("dflt"), Some(23));
    assert!(s.column("nope").is_none());
}

#[test]
fn defaults_of_attributes() {
    let s = Schema::from_toml(&format!(
        "{MIN}[[column]]\nname = \"s\"\ntype = \"string\"\n[[column]]\nname = \"l\"\ntype = \"list<u8>\"\n"
    ))
    .unwrap();
    assert_eq!(
        s.column("s").unwrap().ty,
        ColumnType::Scalar(ScalarType::String { max_len: 255 })
    );
    assert_eq!(
        s.column("l").unwrap().ty,
        ColumnType::List {
            item: ScalarType::int(IntType::U8),
            max_items: 64
        }
    );
    assert!(!s.column("s").unwrap().nullable);
}

#[test]
fn unknown_keys_are_named() {
    match err(&format!("tables = 1\n{MIN}")) {
        SchemaError::UnknownKey { at, key } => {
            assert_eq!(key, "tables");
            assert_eq!(at, "top level");
        }
        e => panic!("{e:?}"),
    }
    match err(&format!("{MIN}maxlen = 4\n")) {
        SchemaError::UnknownKey { at, key } => {
            assert_eq!(key, "maxlen");
            assert_eq!(at, "column 1 (`id`)");
        }
        e => panic!("{e:?}"),
    }
    assert!(
        err(&format!("{MIN}maxlen = 4\n"))
            .to_string()
            .contains("unknown key `maxlen`")
    );
}

#[test]
fn malformed_schemas_are_rejected() {
    let col = |body: &str| format!("{MIN}[[column]]\nname = \"c\"\n{body}\n");
    type Case = (String, fn(&SchemaError) -> bool);
    let cases: Vec<Case> = vec![
        ("not toml [".into(), |e| matches!(e, SchemaError::Toml(_))),
        ("".into(), |e| matches!(e, SchemaError::NoColumns)),
        ("column = 3".into(), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        ("[[column]]\nname = \"a\"\ntype = \"u32\"".into(), |e| {
            matches!(e, SchemaError::NoKey)
        }),
        (format!("{MIN}{}", MIN.replace("\"id\"", "\"id2\"")), |e| {
            matches!(e, SchemaError::MultipleKeys { .. })
        }),
        (format!("{MIN}{MIN}"), |e| {
            matches!(e, SchemaError::DuplicateColumn { .. })
        }),
        (
            "[[column]]\nname = \"k\"\ntype = \"f32\"\nkey = true".into(),
            |e| matches!(e, SchemaError::BadKeyType { .. }),
        ),
        (
            "[[column]]\nname = \"k\"\ntype = \"i64\"\nkey = true".into(),
            |e| matches!(e, SchemaError::BadKeyType { .. }),
        ),
        (
            "[[column]]\nname = \"k\"\ntype = \"u32\"\nkey = true\nnullable = true".into(),
            |e| matches!(e, SchemaError::NullableKey { .. }),
        ),
        (
            "[[column]]\nname = \"k\"\ntype = \"u32\"\nkey = true\ndefault = 1".into(),
            |e| matches!(e, SchemaError::KeyDefault { .. }),
        ),
        (
            "[[column]]\nname = \"Bad\"\ntype = \"u32\"\nkey = true".into(),
            |e| matches!(e, SchemaError::InvalidColumnName { .. }),
        ),
        (col("type = \"u32\"\nkey = 1"), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        (
            col(""),
            |e| matches!(e, SchemaError::MissingKey { key, .. } if key == "type"),
        ),
        (
            "[[column]]\ntype = \"u32\"".into(),
            |e| matches!(e, SchemaError::MissingKey { key, .. } if key == "name"),
        ),
        (col("type = \"u128\""), |e| {
            matches!(e, SchemaError::InvalidType { .. })
        }),
        (col("type = \"array<u8>\""), |e| {
            matches!(e, SchemaError::InvalidType { .. })
        }),
        (col("type = \"array<u8, x>\""), |e| {
            matches!(e, SchemaError::InvalidType { .. })
        }),
        (col("type = \"array<list<u8>, 2>\""), |e| {
            matches!(e, SchemaError::InvalidType { .. })
        }),
        (col("type = \"list<list<u8>>\""), |e| {
            matches!(e, SchemaError::InvalidType { .. })
        }),
        (col("type = \"array<u8, 0>\""), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"list<u8>\"\nmax_items = 0"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"u32\"\nmax_len = 3"), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (col("type = \"string\"\nmin = 3"), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (col("type = \"array<u8, 2>\"\nmax_items = 3"), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (col("type = \"u32\"\nvalues = [\"a\"]"), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (col("type = \"u32\"\nkinds = [\"texture\"]"), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (col("type = \"u32\"\ntable = \"x\""), |e| {
            matches!(e, SchemaError::AttributeNotApplicable { .. })
        }),
        (
            col("type = \"enum\""),
            |e| matches!(e, SchemaError::MissingKey { key, .. } if key == "values"),
        ),
        (col("type = \"enum\"\nvalues = []"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"enum\"\nvalues = [\"a\", \"a\"]"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"enum\"\nvalues = [\"a b\"]"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (
            col("type = \"ref\""),
            |e| matches!(e, SchemaError::MissingKey { key, .. } if key == "table"),
        ),
        (col("type = \"ref\"\ntable = \"x\"\nkey_type = \"f32\""), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        (col("type = \"ref\"\ntable = \"/x\""), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"asset\"\nkinds = [\"pictures\"]"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"asset\"\nkinds = [\"mesh\", \"mesh\"]"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"u8\"\nmin = 300"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"u8\"\nmin = 5\nmax = 4"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"u8\"\nmin = 1.5"), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        (col("type = \"f32\"\nmax = inf"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"f32\"\nmax = 1e300"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"string\"\nmax_len = -1"), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        (col("type = \"string\"\nmax_len = 100000000"), |e| {
            matches!(e, SchemaError::InvalidAttribute { .. })
        }),
        (col("type = \"u8\"\ndefault = \"x\""), |e| {
            matches!(e, SchemaError::BadDefault { .. })
        }),
        (col("type = \"u8\"\nmax = 5\ndefault = 6"), |e| {
            matches!(e, SchemaError::BadDefault { .. })
        }),
        (col("type = \"string\"\nmax_len = 2\ndefault = \"abc\""), |e| {
            matches!(e, SchemaError::BadDefault { .. })
        }),
        (col("type = \"u8\"\ndefault = 1979-05-27"), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
        (col("type = \"u8\"\nnullable = \"yes\""), |e| {
            matches!(e, SchemaError::WrongKeyType { .. })
        }),
    ];
    for (src, pred) in cases {
        let e = err(&src);
        assert!(pred(&e), "wrong error for\n{src}\n=> {e:?}");
        assert!(!e.to_string().is_empty());
    }
    let flags: Vec<String> = (0..65).map(|i| format!("\"f{i}\"")).collect();
    assert!(matches!(
        err(&col(&format!(
            "type = \"flags\"\nvalues = [{}]",
            flags.join(", ")
        ))),
        SchemaError::InvalidAttribute { .. }
    ));
    let flags: Vec<String> = (0..64).map(|i| format!("\"f{i}\"")).collect();
    Schema::from_toml(&col(&format!(
        "type = \"flags\"\nvalues = [{}]",
        flags.join(", ")
    )))
    .unwrap();
}

/// T-TBL-02 (TBL-012 part): the hash ignores TOML formatting, key order and comments, and changes with
/// any schema content.
#[test]
fn schema_hash_is_normalised() {
    let a = Schema::from_toml(
        r#"
        [[column]]
        name = "id"
        type = "u32"
        key = true

        [[column]]
        name = "kind"
        type = "asset"
        kinds = ["texture", "mesh"]

        [[column]]
        name = "w"
        type = "f32"
        min = 0
        default = 1
        "#,
    )
    .unwrap();
    let b = Schema::from_toml(
        "# comment\ncolumn = [ { key = true, type = \"u32\", name = \"id\" }, \
         { kinds = [ \"mesh\" , \"texture\" ], name = \"kind\", type = \"asset\" }, \
         {default=1.0,min=0.0,type=\"f32\",name=\"w\", key = false, nullable = false} ]  # trailing\n",
    )
    .unwrap();
    assert_eq!(a.hash(), b.hash());
    assert_eq!(a, b);
    let c = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::scalar(
            "kind",
            ScalarType::Asset {
                kinds: vec!["texture".into(), "mesh".into()],
            },
        ),
        ColumnDef::scalar(
            "w",
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(-0.0),
                max: None,
            },
        )
        .with_default(1u8),
    ])
    .unwrap();
    assert_eq!(a.hash(), c.hash(), "programmatic schemas hash the same");
    assert_eq!(a.hash().to_hex().len(), 64);

    // Every change of content changes the hash.
    let variants = [
        a.encoded().to_vec(),
        Schema::from_toml(MIN).unwrap().encoded().to_vec(),
        Schema::from_toml(&MIN.replace("u32", "u64"))
            .unwrap()
            .encoded()
            .to_vec(),
        Schema::from_toml(&MIN.replace("u32", "i32"))
            .unwrap()
            .encoded()
            .to_vec(),
        Schema::from_toml(&MIN.replace("\"id\"", "\"key\""))
            .unwrap()
            .encoded()
            .to_vec(),
        Schema::from_toml(&format!("{MIN}min = 1"))
            .unwrap()
            .encoded()
            .to_vec(),
        Schema::from_toml(&format!("{MIN}max = 1"))
            .unwrap()
            .encoded()
            .to_vec(),
    ];
    let hashes: std::collections::HashSet<_> = variants.iter().map(|v| blake3::hash(v)).collect();
    assert_eq!(hashes.len(), variants.len());
    let with = |extra: &str| {
        Schema::from_toml(&format!("{MIN}[[column]]\nname = \"c\"\n{extra}\n"))
            .unwrap()
            .hash()
    };
    let others = [
        with("type = \"u8\""),
        with("type = \"u8\"\nnullable = true"),
        with("type = \"u8\"\ndefault = 1"),
        with("type = \"u8\"\ndefault = 2"),
        with("type = \"string\""),
        with("type = \"string\"\nmax_len = 4"),
        with("type = \"enum\"\nvalues = [\"a\", \"b\"]"),
        with("type = \"enum\"\nvalues = [\"b\", \"a\"]"),
        with("type = \"flags\"\nvalues = [\"a\", \"b\"]"),
        with("type = \"list<u8>\""),
        with("type = \"list<u8>\"\nmax_items = 3"),
        with("type = \"array<u8, 3>\""),
        with("type = \"ref\"\ntable = \"x\""),
        with("type = \"ref\"\ntable = \"y\""),
        with("type = \"ref\"\ntable = \"x\"\nkey_type = \"string\""),
        with("type = \"asset\""),
        with("type = \"asset\"\nkinds = [\"mesh\"]"),
        with("type = \"text\""),
    ];
    let set: std::collections::HashSet<_> = others.iter().collect();
    assert_eq!(set.len(), others.len());
}

#[test]
fn encoding_round_trips_and_rejects_damage() {
    let s = every_type_schema();
    let enc = s.encoded().to_vec();
    let d = Schema::decode(&enc).unwrap();
    assert_eq!(d, s);
    assert_eq!(d.hash(), s.hash());
    assert_eq!(d.columns(), s.columns());
    for n in 0..enc.len() {
        assert!(Schema::decode(&enc[..n]).is_err(), "prefix of {n} bytes accepted");
    }
    let mut longer = enc.clone();
    longer.push(0);
    assert!(Schema::decode(&longer).is_err());
    // Single-byte damage never panics.
    for i in 0..enc.len() {
        for x in [0x01u8, 0x80, 0xff] {
            let mut e = enc.clone();
            e[i] ^= x;
            let _ = Schema::decode(&e);
        }
    }
}

#[test]
fn programmatic_schema() {
    let s = Schema::new(vec![
        ColumnDef::scalar("name", ScalarType::string()).key(),
        ColumnDef::new("pos", ColumnType::parse("array<f32, 3>").unwrap()),
        ColumnDef::new("ids", ColumnType::parse(" list < u64 > ").unwrap()).nullable(),
        ColumnDef::scalar("kind", ScalarType::enumeration(&["a", "b"])).with_default("b"),
    ])
    .unwrap();
    assert_eq!(s.key_type(), KeyType::String);
    assert_eq!(s.column("pos").unwrap().ty.to_string(), "array<f32, 3>");
    assert_eq!(s.column("ids").unwrap().ty.to_string(), "list<u64>");
    assert!(ColumnType::parse("array<u8,2>").is_ok());
    assert!(Schema::new(vec![]).is_err());
}
