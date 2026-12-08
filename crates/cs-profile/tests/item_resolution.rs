//! Combined item numbers (ITM-001 to ITM-003).
#![allow(clippy::unwrap_used)]

use cs_formats::table::{self, NoResolver, SourceOptions, Table};
use cs_profile::engine::{
    engine_tables,
    items::{ITEM_VARIANTS, ITEMS, resolve_rows},
};

fn compile(name: &str, csv: &str) -> Table {
    let tables = engine_tables().unwrap();
    let schema = tables.get(name).unwrap();
    let compiled = table::compile_with_schema(
        schema,
        &format!("{name}.csv"),
        csv.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    Table::from_bytes_expecting(&compiled.bytes, schema).unwrap()
}

#[test]
fn resolves_base_and_combined_numbers() {
    let items = compile(ITEMS, "id,name,variant_set\n8,test.plain,\n12,test.typed,3\n");
    let variants = compile(ITEM_VARIANTS, "id\n7\n");
    let resolve = |number, fallback| resolve_rows(Some(&items), Some(&variants), 2, fallback, number);

    let plain = resolve(8, false).unwrap();
    assert!(plain.variant.is_none());
    assert!(!plain.missing_variant);
    let combined = resolve(13, false).unwrap();
    assert_eq!(combined.variant.unwrap().0, 1);
    assert!(!combined.missing_variant);
    assert_eq!(resolve(12, false).unwrap_err().0, 12);
    let fallback = resolve(12, true).unwrap();
    assert!(fallback.variant.is_none());
    assert!(fallback.missing_variant);
    assert_eq!(resolve(9, true).unwrap_err().0, 9);
    assert_eq!(
        resolve(15, true).unwrap_err().to_string(),
        "unknown item number 15"
    );
}

#[test]
fn handles_disabled_variants_and_variant_key_overflow() {
    let items = compile(ITEMS, "id,name,variant_set\n2000000,test.typed,65535\n");
    let resolve = |divisor, number| resolve_rows(Some(&items), None, divisor, true, number);

    assert!(!resolve(0, 2_000_000).unwrap().missing_variant);
    assert_eq!(resolve(0, 2_000_001).unwrap_err().0, 2_000_001);
    assert_eq!(resolve(0, 0).unwrap_err().0, 0);
    assert_eq!(resolve(1_000_000, 2_000_001).unwrap_err().0, 2_000_001);
}
