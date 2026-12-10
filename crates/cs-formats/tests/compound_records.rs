#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use cs_formats::table::{
    KeyPart, KeyRef, Lookup, NoResolver, ReadOptions, Schema, SourceOptions, Table, Value,
    compile_with_schema,
};

const SCHEMA: &str = r#"
key = ["group", "step", "active"]
unique = [["label", "tag"]]

[[ref]]
columns = ["parent_group", "parent_step", "parent_active"]
table = "entries"

[[column]]
name = "step"
type = "u32"
max = 65535
[[column]]
name = "group"
type = "ref"
table = "groups"
key_type = "string"
[[column]]
name = "active"
type = "bool"
[[column]]
name = "parent_group"
type = "string"
nullable = true
[[column]]
name = "parent_step"
type = "u32"
nullable = true
[[column]]
name = "parent_active"
type = "bool"
nullable = true
[[column]]
name = "label"
type = "string"
[[column]]
name = "tag"
type = "string"
default = "tag"
[[column]]
name = "options"
type = "record"
nullable = true
fields = [
    {name = "position", type = "array<i16, 2>"},
    {name = "levels", type = "list<u32>", default = [3]},
    {name = "note", type = "string", nullable = true},
]
"#;

const LIST: &str = r#"
[[column]]
name = "rewards"
type = "list<record>"
max_items = 1
default = []
fields = [
    {name = "count", type = "u32", default = 4},
    {name = "names", type = "list<string>"},
]
"#;

const SOURCE: &str = r#"
[[row]]
group = "é"
step = 1
active = false
label = "unicode"
[[row]]
group = "a"
step = 10
active = false
label = "ten"
parent_group = "a"
parent_step = 2
parent_active = true
[[row]]
group = "a"
step = 2
active = true
label = "true"
options = {position = [4, -1]}
[[row]]
group = "a"
step = 2
active = false
label = "false"
parent_group = "missing"
"#;

fn assert_record(value: Value<'_>, expected: &[(&str, Value<'_>)]) {
    let fields: Vec<_> = value
        .record_fields()
        .unwrap()
        .map(|(name, value)| (name, value.clone()))
        .collect();
    assert_eq!(fields, expected);
}

#[test]
fn t_tbl_05_order_lookup_records_and_csv() {
    let schema = Schema::from_toml(SCHEMA).unwrap();
    let opts = SourceOptions::default();
    let toml = compile_with_schema(
        &schema,
        "tables/entries.toml",
        SOURCE.as_bytes(),
        &NoResolver,
        &opts,
    )
    .unwrap();
    let csv = concat!(
        "group,step,active,label,parent_group,parent_step,parent_active,options.position\n",
        "a,2,true,true,,,,4;-1\n",
        "a,2,false,false,missing,,,\n",
        "é,1,false,unicode,,,,\n",
        "a,10,false,ten,a,2,true,\n",
    );
    let csv = compile_with_schema(&schema, "tables/entries.csv", csv.as_bytes(), &NoResolver, &opts).unwrap();
    assert_eq!(toml.bytes, csv.bytes);
    let table = Table::from_bytes_expecting(&toml.bytes, &schema).unwrap();
    assert_eq!(table.schema().key_indices(), [1, 0, 2]);
    let prefix = [KeyPart::Str("a"), KeyPart::U32(2)];
    assert_eq!(table.find_prefix(&prefix[..1]), 0..3);
    assert_eq!(table.find_prefix(&prefix), 0..2);
    let key = [prefix[0], prefix[1], KeyPart::Bool(true)];
    assert_eq!(table.find_tuple(&key), Some(1));
    assert_eq!(
        table.find_tuple(&[prefix[0], prefix[1], KeyPart::Bool(false)]),
        Some(0)
    );
    assert_eq!(table.find_prefix(&[KeyPart::Str("é")]), 3..4);
    assert_eq!(table.value_by_name(0, "options"), Some(Value::Null));
    assert_record(
        table.value_by_name(1, "options").unwrap(),
        &[
            ("position", Value::List(vec![Value::Int(4), Value::Int(-1)])),
            ("levels", Value::List(vec![Value::UInt(3)])),
            ("note", Value::Null),
        ],
    );
    assert_eq!(
        toml.unchecked.len(),
        4,
        "only the scalar references to groups are deferred"
    );
    assert_eq!(table.find(table.row(1).unwrap().key()), Some(1));
}

#[test] // TBL-005: a multi-column reference reads its tuple in the target key order, or none if a part is null.
fn t_tbl_05_reference_keys_follow_the_target_key() {
    let schema = Schema::from_toml(SCHEMA).unwrap();
    let compiled = compile_with_schema(
        &schema,
        "tables/entries.toml",
        SOURCE.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    let table = Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap();
    let [reference] = schema.references() else {
        panic!("one compound reference");
    };
    let parent = table
        .reference_key(2, reference)
        .expect("row `ten` names its parent");
    assert_eq!(
        parent.parts(),
        [KeyPart::Str("a"), KeyPart::U32(2), KeyPart::Bool(true)]
    );
    assert_eq!(table.find(KeyRef::Tuple(parent)), Some(1));
    assert_eq!(table.reference_key(0, reference), None, "a null part");
    assert_eq!(table.reference_key(1, reference), None, "no parent");
    assert_eq!(
        table.reference_key(table.len(), reference),
        None,
        "past the last row"
    );
}

#[test]
fn t_tbl_05_record_lists_round_trip_and_bounds() {
    let schema = Schema::from_toml(&format!("{SCHEMA}{LIST}")).unwrap();
    for end in 0..schema.encoded().len() {
        assert!(Schema::decode(&schema.encoded()[..end]).is_err());
    }
    let opts = SourceOptions::default();
    let compile =
        |file, source: &str| compile_with_schema(&schema, file, source.as_bytes(), &NoResolver, &opts);
    let source = format!("{SOURCE}\n[[row.rewards]]\nnames = ['same', 'same']\n");
    let output = compile("tables/entries.toml", &source).unwrap();
    let table = Table::from_bytes_expecting(&output.bytes, &schema).unwrap();
    let Some(Value::List(rewards)) = table.value_by_name(0, "rewards") else {
        panic!("expected a list of records");
    };
    assert_eq!(rewards.len(), 1);
    assert_record(
        rewards[0].clone(),
        &[
            ("count", Value::UInt(4)),
            ("names", Value::List(vec![Value::Str("same"), Value::Str("same")])),
        ],
    );
    let word =
        |bytes: &[u8], offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!(&output.bytes[8..10], &2u16.to_le_bytes());
    assert_eq!(word(&output.bytes, 16), 10);
    let directory = word(&output.bytes, 56) as usize;
    assert_eq!(&output.bytes[directory + 8..directory + 10], &3u16.to_le_bytes());
    let columns = word(&output.bytes, 64) as usize;
    let rewards = columns + 9 * 24;
    let names = columns + 14 * 24;
    assert_eq!(
        word(&output.bytes, rewards + 20),
        0,
        "record parent has no data bytes"
    );
    assert_eq!(
        word(&output.bytes, rewards + 12),
        5 * 4,
        "one offset per row plus the terminal offset"
    );
    assert_eq!(
        word(&output.bytes, names + 12),
        2 * 4,
        "one offset per record plus the terminal offset"
    );
    assert_eq!(word(&output.bytes, names + 20), 2 * 4, "two string indices");
    let offsets = word(&output.bytes, rewards + 8) as usize;
    let mut oversized = output.bytes.clone();
    oversized[offsets + 4..offsets + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Table::from_bytes(&oversized).is_err());

    for end in 0..output.bytes.len() {
        assert!(
            Table::from_bytes(&output.bytes[..end]).is_err(),
            "accepted prefix of {end} bytes"
        );
    }
    let options = ReadOptions {
        max_bytes: output.bytes.len() - 1,
        expected_schema: None,
    };
    assert!(Table::from_bytes_with(&output.bytes, &options).is_err());
    let source = format!("{source}\n[[row.rewards]]\nnames = []\n");
    let errors = compile("tables/entries.toml", &source).unwrap_err();
    assert_eq!(errors[0].column_name.as_deref(), Some("rewards"));
    assert!(errors[0].message.contains("1"));
    let errors = compile("tables/entries.csv", "group,step,active,label\n").unwrap_err();
    assert_eq!(errors[0].column_name.as_deref(), Some("rewards"));
    assert!(errors[0].message.contains("require TOML"));
}

#[test]
fn record_defaults_are_part_of_the_normalised_schema() {
    let schema = Schema::from_toml(
        r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "settings"
type = "record"
default = { numbers = [1, 2] }
fields = [
    {name = "kind", type = "string", default = "default"},
    {name = "numbers", type = "list<i32>"},
    {name = "enabled", type = "bool", nullable = true},
]
"#,
    )
    .unwrap();
    assert_eq!(Schema::decode(schema.encoded()).unwrap(), schema);
    let compiled = compile_with_schema(
        &schema,
        "tables/config.toml",
        b"[[row]]\nid = 1\n",
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    let table = Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap();
    assert_record(
        table.value_by_name(0, "settings").unwrap(),
        &[
            ("kind", Value::Str("default")),
            ("numbers", Value::List(vec![Value::Int(1), Value::Int(2)])),
            ("enabled", Value::Null),
        ],
    );
}

#[test]
fn t_tbl_05_invalid_keys_references_and_fields() {
    let schema = Schema::from_toml(SCHEMA).unwrap();
    for (source, column, message) in [
        (
            format!("{SOURCE}\n[[row]]\ngroup = 'a'\nstep = 2\nactive = true\nlabel = 'duplicate'"),
            "group",
            "duplicate key",
        ),
        (
            SOURCE.replace("label = \"true\"", "label = \"ten\""),
            "label",
            "duplicate unique set",
        ),
        (
            SOURCE.replace("step = 10", "step = 65536"),
            "step",
            "out of range",
        ),
        (
            SOURCE.replace("parent_step = 2", "parent_step = 3"),
            "parent_group",
            "no row with key",
        ),
        (
            SOURCE.replace("position = [4, -1]", "position = [4, -1], unknown = 1"),
            "options",
            "unknown field",
        ),
    ] {
        let errors = compile_with_schema(
            &schema,
            "tables/entries.toml",
            source.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap_err();
        let error = errors
            .iter()
            .find(|e| e.message.contains(message))
            .unwrap_or_else(|| panic!("{errors:?}"));
        assert_eq!(error.file, "tables/entries.toml");
        assert_eq!(error.column_name.as_deref(), Some(column));
        assert!(error.location.is_some());
    }
    assert!(Schema::from_toml(&SCHEMA.replace("type = \"array<i16, 2>\"", "type = \"record\"")).is_err());
    assert!(
        Schema::from_toml(&SCHEMA.replace("type = \"array<i16, 2>\"", "type = \"list<record>\"")).is_err()
    );

    let other = SCHEMA.replace("table = \"entries\"", "table = \"target\"");
    let schema = Schema::from_toml(&other).unwrap();
    let resolver = |table: &str, _key: cs_formats::table::KeyRef<'_>| {
        if table == "target" {
            Lookup::Missing
        } else {
            Lookup::Unknown
        }
    };
    let errors = compile_with_schema(
        &schema,
        "tables/entries.toml",
        SOURCE.as_bytes(),
        &resolver,
        &SourceOptions::default(),
    )
    .unwrap_err();
    assert_eq!(errors.len(), 1, "the null tuple is skipped: {errors:?}");
    assert!(
        errors[0]
            .to_string()
            .contains("tables/entries.toml:12:16: column \"parent_group\"")
    );
}
