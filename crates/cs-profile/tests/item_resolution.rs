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

// ITM-031 (Q-2609): the complete profile's costume row brings companion parts that pass the slot checks; naming the
// row's own part slot is refused, naming the column.
#[test]
fn itm_031_q2609_complete_profile_costume_companions_pass_the_slot_checks() {
    use cs_profile::engine::{
        items::{EQUIPMENT_SLOTS, ItemAudience, ItemProfile, ItemTables, validate_tables},
        profile_schema,
    };
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/complete-profile");
    let tables = engine_tables().unwrap();
    let profile = cs_profile::Profile::load(
        &cs_profile::FolderSource::new(&fixture),
        &profile_schema().unwrap(),
        &tables,
    )
    .unwrap();
    let profile = ItemProfile::from_profile(profile, &tables).unwrap();
    let source = std::fs::read_to_string(fixture.join("tables/equipment_slots.toml")).unwrap();
    let compile = |source: &str| {
        let schema = tables.get(EQUIPMENT_SLOTS).unwrap();
        let compiled = table::compile_with_schema(
            schema,
            "tables/equipment_slots.toml",
            source.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap()
    };
    let slots = compile(&source);
    assert_eq!(
        cs_profile::engine::items::slot_companions(&slots.get(2u32).unwrap().get("companions").unwrap()),
        [("head", 1000), ("hair_alt", 3000)]
    );
    let check = |source: &str| {
        let slots = compile(source);
        validate_tables(
            &profile,
            ItemTables {
                items: None,
                variants: None,
                equipment_slots: Some(&slots),
                item_looks: None,
                effects: None,
            },
            ItemAudience::Client,
            |_| {},
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
    };
    assert_eq!(check(&source), Ok(()));
    let own = source.replace("part_slot = \"head\"", "part_slot = \"body\"");
    let error = check(&own).unwrap_err();
    assert!(
        error.contains("table equipment_slots, row key 2, column companions"),
        "{error}"
    );
}
