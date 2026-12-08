//! TBL-007, TBL-014 and TBL-022 unique constraints.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_formats::table::{NoResolver, Schema, SourceFormat, Table, source};

const COLUMNS: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "name"
type = "string"
nullable = true
[[column]]
name = "group"
type = "u8"
"#;

#[test]
fn single_column_and_nulls() {
    let schema = Schema::from_toml(&format!(
        "{COLUMNS}\n[[column]]\nname = 'tag'\ntype = 'u8'\nnullable = true\nunique = true\n"
    ))
    .unwrap();
    let bytes = b"id,group,tag\n1,1,\n2,1,\n3,1,7\n4,1,8\n";
    let compiled = source::compile_format(
        &schema,
        "values.csv",
        bytes,
        SourceFormat::Csv,
        &NoResolver,
        &Default::default(),
    )
    .unwrap();
    let table = Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap();
    assert_eq!(table.schema().unique_sets(), &[vec!["tag".to_owned()]]);

    let bytes = b"id,group,tag\n1,1,7\n2,2,7\n";
    let errors = source::compile_format(
        &schema,
        "values.csv",
        bytes,
        SourceFormat::Csv,
        &NoResolver,
        &Default::default(),
    )
    .unwrap_err();
    let error = errors[0].to_string();
    for part in ["values.csv", "3:", "tag", "duplicate unique set"] {
        assert!(error.contains(part), "{error}");
    }
}

#[test]
fn pair_compares_only_complete_tuples() {
    let schema = Schema::from_toml(&format!("unique = [['name', 'group']]\n{COLUMNS}")).unwrap();
    let equivalent = Schema::from_toml(&format!("unique = [['group', 'name']]\n{COLUMNS}")).unwrap();
    assert_eq!(schema.hash(), equivalent.hash());
    assert_ne!(schema.hash(), Schema::from_toml(COLUMNS).unwrap().hash());
    let bytes = b"id,group,name\n1,1,oak\n2,2,oak\n3,1,pine\n4,1,\n5,1,\n";
    source::compile_format(
        &schema,
        "values.csv",
        bytes,
        SourceFormat::Csv,
        &NoResolver,
        &Default::default(),
    )
    .unwrap();

    let bytes = b"id,group,name\n9,1,oak\n2,1,oak\n";
    let errors = source::compile_format(
        &schema,
        "values.csv",
        bytes,
        SourceFormat::Csv,
        &NoResolver,
        &Default::default(),
    )
    .unwrap_err();
    assert!(
        errors[0]
            .to_string()
            .contains("duplicate unique set (group, name)")
    );
}

#[test]
fn rejects_invalid_unique_declarations_and_damaged_directory() {
    for (set, expected) in [
        ("['name', 'group', 'a', 'b', 'c']", "one to four"),
        ("['id']", "key column"),
        ("['name', 'name']", "repeated column"),
        ("['missing']", "unknown column"),
    ] {
        let error = Schema::from_toml(&format!("unique = [{set}]\n{COLUMNS}"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
    let schema = Schema::from_toml(&format!("unique = [['name']]\n{COLUMNS}")).unwrap();
    let bytes = schema.encoded();
    assert_eq!(Schema::decode(bytes).unwrap(), schema);
    assert!(Schema::decode(&bytes[..bytes.len() - 1]).is_err());
    // A one-column set named "name" occupies 9 bytes, after the 4-byte set count.
    let mut oversized = bytes.to_vec();
    let count = oversized.len() - 13;
    oversized[count..count + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Schema::decode(&oversized).is_err());
}

#[test]
fn unique_sets_compare_normalized_values_after_defaults() {
    let schema = Schema::from_toml(&format!(
        "{COLUMNS}\n[[column]]\nname = 'offsets'\ntype = 'list<f32>'\ndefault = [0.0]\nunique = true\n"
    ))
    .unwrap();
    let errors = source::compile_with_schema(
        &schema,
        "values.toml",
        b"[[row]]\nid = 1\ngroup = 1\n[[row]]\nid = 2\ngroup = 1\noffsets = [-0.0]\n",
        &NoResolver,
        &Default::default(),
    )
    .unwrap_err();
    assert_eq!(errors[0].column_name.as_deref(), Some("offsets"));
    assert!(errors[0].message.contains("duplicate unique set"));
}

#[test]
fn rejects_oversized_and_truncated_unique_toml() {
    let entries = "[\"name\"],".repeat(cs_formats::table::MAX_COLUMNS + 1);
    let source = format!("unique = [{entries}]\n{COLUMNS}");
    let error = Schema::from_toml(&source).unwrap_err().to_string();
    assert!(error.contains("too many sets"), "{error}");
    assert!(Schema::from_toml("unique = [[\"name\"]").is_err());
}
