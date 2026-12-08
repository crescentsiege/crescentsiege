//! T-TBL-01 (TBL-020, TBL-021, TBL-022, TBL-032): a schema with every column type compiles from TOML and
//! from CSV to identical bytes; every kind of bad row fails in both forms with the exact file, line and
//! column.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::table::{
    AssetLookup, KeyRef, KeyValue, Lookup, NoResolver, RefResolver, RefTarget, SourceError, SourceLoc,
    SourceOptions, Table, Value, compile,
};

const EVERY_TYPE_SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "flag"
type = "bool"

[[column]]
name = "v_i8"
type = "i8"

[[column]]
name = "v_i16"
type = "i16"
min = -100
max = 100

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
min = 0

[[column]]
name = "name"
type = "string"
max_len = 12

[[column]]
name = "label"
type = "text"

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

[[column]]
name = "owner"
type = "ref"
table = "owners"
key_type = "string"
nullable = true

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
name = "pos"
type = "array<i16, 3>"

[[column]]
name = "notes"
type = "list<string>"
max_items = 3
default = []

[[column]]
name = "drops"
type = "list<u8>"
nullable = true

[[column]]
name = "opt"
type = "i32"
nullable = true

[[column]]
name = "level"
type = "u8"
min = 1
max = 60
default = 1

[[column]]
name = "title"
type = "string"
default = "none"
"#;

const EVERY_TYPE_TOML: &str = r#"# Three items, every column type.
[[row]]
id = 1
flag = true
v_i8 = -128
v_i16 = 100
v_i32 = -2147483648
v_i64 = -9223372036854775808
v_u8 = 255
v_u16 = 65535
v_u32 = 4294967295
v_u64 = 18446744073709551615
v_f32 = 0.1
v_f64 = 1e300
name = "a, \"b\""
label = "item.1.name"
icon = "icons/sword.ktx2"
parent = 2
owner = "smith"
class = "warrior"
tags = ["rare", "bound"]
pos = [1, -2, 3]
notes = ["x;y", "back\\slash", ""]
drops = []
opt = 5
level = 60
title = "Sword"

[[row]]
id = 2
flag = false
v_i8 = 0
v_i16 = -100
v_i32 = 0
v_i64 = 0
v_u8 = 0
v_u16 = 0
v_u32 = 0
v_u64 = 0
v_f32 = -1.5
v_f64 = 0
name = ""
label = "item.2.name"
class = "mage"
pos = [0, 0, 0]

[[row]]
id = 3
flag = true
v_i8 = 127
v_i16 = 7
v_i32 = 2147483647
v_i64 = 9223372036854775807
v_u8 = 1
v_u16 = 2
v_u32 = 3
v_u64 = 4
v_f32 = 3.25
v_f64 = 0.5
name = "été"
label = "item.3.name"
parent = 1
class = "mage"
tags = ["bound"]
pos = [-32768, 32767, 0]
notes = ["only"]
drops = [1, 2]
opt = -7
"#;

/// The same rows as CSV, in another row order.
const EVERY_TYPE_CSV: &str = "\
id,flag,v_i8,v_i16,v_i32,v_i64,v_u8,v_u16,v_u32,v_u64,v_f32,v_f64,name,label,icon,parent,owner,class,tags,pos,notes,drops,opt,level,title
3,true,127,7,2147483647,9223372036854775807,1,2,3,4,3.25,0.5,\u{e9}t\u{e9},item.3.name,,1,,mage,bound,-32768;32767;0,only,1;2,-7,,
1,true,-128,100,-2147483648,-9223372036854775808,255,65535,4294967295,18446744073709551615,0.1,1e300,\"a, \"\"b\"\"\",item.1.name,icons/sword.ktx2,2,smith,warrior,rare|bound,1;-2;3,x\\;y;back\\\\slash;,\"\",5,60,Sword
2,false,0,-100,0,0,0,0,0,0,-1.5,0,\"\",item.2.name,,,,mage,,0;0;0,,,,,
";

fn opts() -> SourceOptions {
    SourceOptions::default()
}

#[test]
fn t_tbl_01_toml_and_csv_compile_to_identical_bytes() {
    let schema = EVERY_TYPE_SCHEMA.as_bytes();
    let from_toml = compile(
        "tables/items.schema.toml",
        schema,
        "tables/items.toml",
        EVERY_TYPE_TOML.as_bytes(),
        &NoResolver,
        &opts(),
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
    let from_csv = compile(
        "tables/items.schema.toml",
        schema,
        "tables/items.csv",
        EVERY_TYPE_CSV.as_bytes(),
        &NoResolver,
        &opts(),
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
    assert_eq!(from_toml.bytes, from_csv.bytes);
    assert_eq!(from_toml.rows, 3);
    // CRLF line endings give the same table.
    let crlf = EVERY_TYPE_CSV.replace('\n', "\r\n");
    let from_crlf = compile(
        "tables/items.schema.toml",
        schema,
        "tables/items.csv",
        crlf.as_bytes(),
        &NoResolver,
        &opts(),
    )
    .unwrap();
    assert_eq!(from_crlf.bytes, from_toml.bytes);
    // Compiling twice gives identical bytes (TBL-032).
    let again = compile(
        "tables/items.schema.toml",
        schema,
        "tables/items.toml",
        EVERY_TYPE_TOML.as_bytes(),
        &NoResolver,
        &opts(),
    )
    .unwrap();
    assert_eq!(again.bytes, from_toml.bytes);

    // Self references (`parent`) are checked against the table's own rows; `owner` and the asset are left
    // unchecked, with their positions.
    assert_eq!(from_toml.unchecked.len(), 2);
    let icon = &from_toml.unchecked[0];
    assert_eq!(
        (icon.column_name.as_str(), icon.location),
        ("icon", SourceLoc::new(17, 8))
    );
    assert_eq!(
        icon.target,
        RefTarget::Asset {
            id: "icons/sword.ktx2".into(),
            kinds: vec!["texture".into()]
        }
    );
    let u = &from_toml.unchecked[1];
    assert_eq!(u.file, "tables/items.toml");
    assert_eq!(u.location, SourceLoc::new(19, 9));
    assert_eq!(u.column_name, "owner");
    assert_eq!(
        u.target,
        RefTarget::Key {
            table: "owners".into(),
            key: KeyValue::Str("smith".into())
        }
    );
    let u = &from_csv.unchecked[1];
    assert_eq!(
        (u.file.as_str(), u.location),
        ("tables/items.csv", SourceLoc::new(3, 144))
    );

    // The values are what the sources say.
    let t = Table::from_bytes(&from_csv.bytes).unwrap();
    let r = t.get(1u32).unwrap();
    assert_eq!(r.get("name"), Some(Value::Str("a, \"b\"")));
    assert_eq!(r.get("v_u64"), Some(Value::UInt(u64::MAX)));
    assert_eq!(r.get("v_i64"), Some(Value::Int(i64::MIN)));
    assert_eq!(r.get("v_f32"), Some(Value::F32(0.1)));
    assert_eq!(
        r.get("notes"),
        Some(Value::List(vec![
            Value::Str("x;y"),
            Value::Str("back\\slash"),
            Value::Str("")
        ]))
    );
    assert_eq!(r.get("drops"), Some(Value::List(vec![])));
    let r = t.get(2u32).unwrap();
    assert_eq!(r.get("name"), Some(Value::Str("")));
    assert_eq!(r.get("icon"), Some(Value::Null));
    assert_eq!(r.get("drops"), Some(Value::Null));
    assert_eq!(r.get("opt"), Some(Value::Null));
    assert_eq!(r.get("level"), Some(Value::UInt(1)));
    assert_eq!(r.get("title"), Some(Value::Str("none")));
    assert_eq!(r.get("notes"), Some(Value::List(vec![])));
    let r = t.get(3u32).unwrap();
    assert_eq!(r.get("name"), Some(Value::Str("\u{e9}t\u{e9}")));
    let Some(Value::Flags(f)) = r.get("tags") else {
        panic!()
    };
    assert_eq!(f.names().collect::<Vec<_>>(), vec!["bound"]);
}

const ITEMS_SCHEMA: &str = r#"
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
name = "owner"
type = "ref"
table = "owners"
nullable = true

[[column]]
name = "parent"
type = "ref"
table = "items"
nullable = true
"#;

/// Knows table `owners`, whose keys are 0 to 9.
struct Owners;

impl RefResolver for Owners {
    fn table_key(&self, table: &str, key: KeyRef<'_>) -> Lookup {
        match (table, key) {
            ("owners", KeyRef::U32(k)) if k < 10 => Lookup::Found,
            ("owners", _) => Lookup::Missing,
            _ => Lookup::Unknown,
        }
    }

    fn asset_kind(&self, _: &str) -> AssetLookup<'_> {
        AssetLookup::Unknown
    }
}

fn errors_of(file: &str, source: &str) -> Vec<SourceError> {
    compile(
        "tables/items.schema.toml",
        ITEMS_SCHEMA.as_bytes(),
        file,
        source.as_bytes(),
        &Owners,
        &opts(),
    )
    .expect_err("source should fail")
}

/// (line, column, column name, message) of each error.
fn summary(errors: &[SourceError]) -> Vec<(usize, usize, Option<&str>, &str)> {
    errors
        .iter()
        .map(|e| {
            let l = e.location.expect("errors have positions");
            (l.line, l.column, e.column_name.as_deref(), e.message.as_str())
        })
        .collect()
}

const BAD_TOML: &str = r#"[[row]]
id = 1
name = "sword"
level = 10

[[row]]
id = 2
name = "axe"
level = 10
colour = "red"

[[row]]
id = 3
level = 10

[[row]]
id = 4
name = "bow"
level = "ten"

[[row]]
id = 5
name = "staff"
level = 61

[[row]]
id = 1
name = "dagger"
level = 10

[[row]]
id = 6
name = "longsword"
level = 10

[[row]]
id = 7
name = "mace"
level = 10
owner = 12

[[row]]
id = 8
name = "spear"
level = 10
parent = 99
"#;

#[test]
fn t_tbl_01_bad_rows_in_toml() {
    let errors = errors_of("tables/items.toml", BAD_TOML);
    assert!(errors.iter().all(|e| e.file == "tables/items.toml"));
    assert_eq!(
        summary(&errors),
        vec![
            (10, 1, Some("colour"), "unknown column"),
            (12, 1, Some("name"), "missing required value"),
            (19, 9, Some("level"), "expected integer (u8), found string"),
            (24, 9, Some("level"), "61 is out of range (1 to 60)"),
            (27, 6, Some("id"), "duplicate key 1 (first used at 1:1)"),
            (33, 8, Some("name"), "string is 9 bytes; at most 8 are allowed"),
            (40, 9, Some("owner"), "no row with key 12 in table `owners`"),
            (46, 10, Some("parent"), "no row with key 99 in table `items`"),
        ]
    );
    assert_eq!(
        errors[3].to_string(),
        "tables/items.toml:24:9: column \"level\": 61 is out of range (1 to 60)"
    );
}

const BAD_CSV: &str = "\
id,name,level,owner,parent,colour
1,sword,10,,,
3,,10,,,
4,bow,ten,,,
5,staff,61,,,
1,dagger,10,,,
6,longsword,10,,,
7,mace,10,12,,
8,spear,10,,99,
";

#[test]
fn t_tbl_01_bad_rows_in_csv() {
    let errors = errors_of("tables/items.csv", BAD_CSV);
    assert!(errors.iter().all(|e| e.file == "tables/items.csv"));
    assert_eq!(
        summary(&errors),
        vec![
            (1, 28, Some("colour"), "unknown column"),
            (3, 3, Some("name"), "missing required value"),
            (4, 7, Some("level"), "expected an integer (u8), found `ten`"),
            (5, 9, Some("level"), "61 is out of range (1 to 60)"),
            (6, 1, Some("id"), "duplicate key 1 (first used at 2:1)"),
            (7, 3, Some("name"), "string is 9 bytes; at most 8 are allowed"),
            (8, 11, Some("owner"), "no row with key 12 in table `owners`"),
            (9, 13, Some("parent"), "no row with key 99 in table `items`"),
        ]
    );
    assert_eq!(
        errors[5].to_string(),
        "tables/items.csv:7:3: column \"name\": string is 9 bytes; at most 8 are allowed"
    );
}

#[test]
fn schema_and_file_level_errors() {
    let e = compile(
        "tables/x.schema.toml",
        b"[[column]\n",
        "tables/x.csv",
        b"",
        &NoResolver,
        &opts(),
    )
    .unwrap_err();
    assert_eq!(e[0].file, "tables/x.schema.toml");
    assert_eq!(e[0].location, Some(SourceLoc::new(1, 10)));
    let e = compile(
        "tables/x.schema.toml",
        b"[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\nbogus = 1\n",
        "tables/x.csv",
        b"id\n1\n",
        &NoResolver,
        &opts(),
    )
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].location, None);
    assert!(e[0].to_string().starts_with("tables/x.schema.toml: "), "{}", e[0]);
    assert!(e[0].message.contains("unknown key `bogus`"));
    let e = compile(
        "s.schema.toml",
        ITEMS_SCHEMA.as_bytes(),
        "tables/x.txt",
        b"",
        &NoResolver,
        &opts(),
    )
    .unwrap_err();
    assert!(e[0].message.contains(".toml or .csv"));
    let small = SourceOptions {
        max_bytes: 10,
        ..opts()
    };
    let e = compile(
        "s.schema.toml",
        ITEMS_SCHEMA.as_bytes(),
        "tables/x.csv",
        b"id",
        &NoResolver,
        &small,
    )
    .unwrap_err();
    assert!(e[0].message.contains("limit is 10"), "{e:?}");
}

#[test]
fn toml_specific_errors() {
    let src = "title = \"x\"\n[[row]]\nid = 1\nname = \"a\"\nlevel = 1979-05-27\n[[row]]\nid = 2\nname = { a = 1 }\nlevel = 99999999999999999999999999999999999999999\n";
    let errors = errors_of("tables/items.toml", src);
    assert_eq!(
        summary(&errors),
        vec![
            (
                1,
                1,
                None,
                "unknown top-level key `title`: rows are written as [[row]] tables"
            ),
            (5, 9, Some("level"), "dates and times are not supported in tables"),
            (8, 8, Some("name"), "expected string, found record"),
            (
                9,
                9,
                Some("level"),
                "integer 99999999999999999999999999999999999999999 is out of range"
            ),
        ]
    );
    let errors = errors_of("tables/items.toml", "[[row]]\nid = 1\nid = 2\n");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].location, Some(SourceLoc::new(3, 1)));
    assert!(errors[0].message.starts_with("invalid TOML: "));
    let errors = errors_of("tables/items.toml", "row = 5\n");
    assert_eq!(
        summary(&errors),
        vec![(1, 7, None, "`row` must be an array of tables, written as [[row]]")]
    );
    // An empty source is an empty table.
    let ok = compile(
        "s.schema.toml",
        ITEMS_SCHEMA.as_bytes(),
        "tables/items.toml",
        b"",
        &NoResolver,
        &opts(),
    )
    .unwrap();
    assert_eq!(ok.rows, 0);
}
