//! Data acceptance for SVD-004, SVD-005, TBL-010 and ISV-140/150.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::path::Path;

use cs_formats::table::{self, KeyRef, NoResolver, Schema, SourceOptions, Table};
use cs_pack_core::Role;
use cs_profile::engine::{engine_tables, item_server::*, npcs, profile_schema};
use cs_profile::rules::{RuleSignature, RuleType, check_loot_owner_shape, engine_rule};
use cs_profile::{FolderSource, MANIFEST_ID, MemorySource, Origin, Profile, ValueType};

const ITEMS_FILE: &str = "profile/items.toml";
const RULES: &[&str] = &[
    "carry_capacity",
    "can_equip",
    "can_move",
    "item_check_values",
    "tooltip_extra",
    "can_use",
    "use_item",
    "wear_amount",
    "loot_owner",
    "drop_money",
    "drop_rate",
    "produce_item",
    "party_loot_receiver",
    "party_money_share",
    "shop_entries",
    "buy_price",
    "shop_tax",
    "sell_price",
    "repair_price",
    "storage_open",
    "trade_allowed",
    "service_outcome",
    "service_text_check",
    "stat_point_cost",
];

fn compile(
    schema: &Schema,
    file: &str,
    source: &str,
) -> Result<table::CompiledSource, Vec<table::SourceError>> {
    table::compile_with_schema(
        schema,
        file,
        source.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
}

#[test]
fn item_tables_compile_from_authoring_sources() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/complete-profile/tables");
    let tables = engine_tables().unwrap();
    for (name, csv, version) in [
        (SHOPS, "id\n1\n", 1),
        (SHOP_ITEMS, "shop,item,page,place\n1,1,0,0\n", 2),
        (DROP_TABLES, "id,mode\n1,one_of\n", 1),
        (DROP_ENTRIES, "table,index,kind,value,chance\n1,0,item,1,25\n", 2),
        (PRODUCTION, "code,index,item,weight\n1,0,1,1\n", 2),
        (SERVICE_RECIPES, "service,id\n1,1\n", 2),
    ] {
        assert_eq!(npcs::table_role(name), Some(Role::Server));
        let schema = tables.get(name).unwrap();
        let source = std::fs::read_to_string(fixture.join(format!("{name}.toml"))).unwrap();
        let toml = compile(schema, &format!("tables/{name}.toml"), &source).unwrap();
        let table = Table::from_bytes_expecting(&toml.bytes, schema).unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.format_version(), version);
        let csv = compile(schema, &format!("tables/{name}.csv"), csv);
        if name == SERVICE_RECIPES {
            let error = csv.unwrap_err();
            assert!(error.iter().any(|e| e.to_string().contains("match")), "{error:?}");
        } else {
            assert_eq!(csv.unwrap().bytes, toml.bytes, "{name}");
        }
    }
}

/// Q-1743 (WLD-111, ISV-061): a shop listing's `price` is at most 2^53 - 1; a larger one is refused when the table
/// is built.
#[test]
fn q1743_shop_item_price_is_at_most_2_53_minus_1() {
    let tables = engine_tables().unwrap();
    let schema = tables.get(SHOP_ITEMS).unwrap();
    let row = |price: u64| format!("shop,item,page,place,price\n1,1,0,0,{price}\n");
    assert!(compile(schema, "tables/shop_items.csv", &row((1 << 53) - 1)).is_ok());
    let errors = compile(schema, "tables/shop_items.csv", &row(1 << 53)).unwrap_err();
    assert!(
        errors.iter().any(|error| error.to_string().contains("price")),
        "{errors:?}"
    );
}

#[test]
fn item_table_references_and_row_checks_report_the_location() {
    let tables = engine_tables().unwrap();
    for (name, cells, key, column) in [
        (npcs::NPC_COMBAT, "id = 1\nshop = 7", "1", "shop"),
        (npcs::NPC_COMBAT, "id = 1\ndrop_table = 7", "1", "drop_table"),
        (
            DROP_ENTRIES,
            "table = 1\nindex = 0\nkind = 'table'\nvalue = 7\nchance = 1",
            "(1, 0)",
            "value",
        ),
        (
            DROP_ENTRIES,
            "table = 1\nindex = 0\nkind = 'produce'\nvalue = 65536\nchance = 1",
            "(1, 0)",
            "value",
        ),
    ] {
        let file = format!("tables/{name}.toml");
        let schema = tables.get(name).unwrap();
        let compiled = compile(schema, &file, &format!("[[row]]\n{cells}\n")).unwrap();
        let table = Table::from_bytes_expecting(&compiled.bytes, schema).unwrap();
        let error =
            npcs::validate_table(&file, name, &table, |_, key| Some(key != KeyRef::U32(7))).unwrap_err();
        for part in [&file, name, key, column] {
            assert!(error.contains(part), "{error}");
        }
    }

    struct Missing;
    impl table::RefResolver for Missing {
        fn table_key(&self, _: &str, _: KeyRef<'_>) -> table::Lookup {
            table::Lookup::Missing
        }
    }
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/complete-profile/tables");
    for (name, columns) in [
        (SHOP_ITEMS, &["shop", "item"] as &[&str]),
        (DROP_ENTRIES, &["table"]),
        (PRODUCTION, &["item"]),
        (
            SERVICE_RECIPES,
            &["service", "materials.item", "success.grant_table"],
        ),
    ] {
        let schema = tables.get(name).unwrap();
        let file = format!("tables/{name}.toml");
        let source = std::fs::read(fixture.join(format!("{name}.toml"))).unwrap();
        let error = table::compile_with_schema(schema, &file, &source, &Missing, &SourceOptions::default())
            .unwrap_err();
        for column in columns {
            assert!(
                error.iter().any(|error| error.file == file
                    && error.location.is_some()
                    && error.column_name.as_deref() == Some(column)),
                "{error:?}"
            );
        }
    }
}

#[test]
fn profile_can_add_a_shop_column() {
    let schema = r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "currency"
type = "u8"
default = 0
[[column]]
name = "buys"
type = "bool"
default = true
[[column]]
name = "pages"
type = "u8"
min = 1
max = 32
default = 1
[[column]]
name = "page_size"
type = "u8"
min = 1
max = 64
default = 24
[[column]]
name = "grant_state"
type = "u8"
default = 0
[[column]]
name = "grant_lifetime"
type = "u32"
default = 0
[[column]]
name = "tag"
type = "string"
"#;
    let source = MemorySource::new()
        .with(MANIFEST_ID, common::manifest("1.4", &[], &[SHOPS]))
        .with("profile/tables/shops.schema.toml", schema);
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    let schema = profile.tables().schema(SHOPS).unwrap();
    let compiled = compile(schema, "tables/shops.csv", "id,tag\n1,example\n").unwrap();
    let table = profile.tables().open(SHOPS, &compiled.bytes).unwrap();
    assert_eq!(
        table.get(1u32).unwrap().get("tag"),
        Some(table::Value::Str("example"))
    );
}

#[test]
fn item_values_default_load_and_reject_invalid_values() {
    let mut declarations = cs_profile::ProfileSchema::new();
    register_profile(&mut declarations).unwrap();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = Profile::defaults(&schema, &tables);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/complete-profile");
    let complete = Profile::load(&FolderSource::new(fixture), &schema, &tables).unwrap();
    for entry in declarations.entries().chain(
        [
            "ground.look",
            "ground.model",
            "ground.model_scale",
            "ground.model_offset",
        ]
        .into_iter()
        .map(|name| schema.entry(name).unwrap()),
    ) {
        let full = &entry.name;
        assert_eq!(defaults.get(full), Some(&entry.default), "{full}");
        assert_eq!(
            complete.origin(full),
            Some(&Origin::File(ITEMS_FILE.into())),
            "{full}"
        );
        let key = full.strip_prefix("items.").unwrap_or(full);
        let invalid = match &entry.ty {
            ValueType::Int { max, .. } => (max + 1).to_string(),
            ValueType::Float { max, .. } => (max + 1.0).to_string(),
            ValueType::String { .. } => format!("{:?}", "a".repeat(4097)),
            ValueType::List { max_items, .. } => {
                format!("[{}]", vec!["0"; *max_items as usize + 1].join(", "))
            }
            ValueType::Enum { .. } => "'unknown'".into(),
            ValueType::Optional(_) => "'INVALID!'".into(),
            _ => "0".into(),
        };
        let source = MemorySource::new()
            .with(MANIFEST_ID, common::manifest("1.4", &["items"], &[]))
            .with(ITEMS_FILE, format!("{key} = {invalid}\n"));
        let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
        assert!(error.contains(ITEMS_FILE) && error.contains(key), "{error}");
    }
}

#[test]
fn item_rule_exports_are_accepted_and_signatures_round_trip() {
    let mut source = MemorySource::new().with(MANIFEST_ID, common::manifest("1.4", &[], &[]));
    for name in RULES {
        let signature = engine_rule(name).unwrap();
        let toml = toml::to_string(signature).unwrap();
        assert_eq!(toml::from_str::<RuleSignature>(&toml).unwrap(), *signature);
        assert_eq!(
            signature.client_side,
            matches!(
                *name,
                "buy_price"
                    | "sell_price"
                    | "repair_price"
                    | "can_move"
                    | "can_equip"
                    | "item_check_values"
                    | "tooltip_extra"
            )
        );
        source.insert(
            format!("profile/rules/{name}.luau"),
            format!("return {{ {name} = function() end }}"),
        );
    }
    let profile = Profile::load_with_rule_exports(
        &source,
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
        |_, _, chunk| {
            let chunk = std::str::from_utf8(chunk).unwrap();
            Ok(vec![chunk.split_whitespace().nth(2).unwrap().to_owned()])
        },
    )
    .unwrap();
    assert_eq!(profile.rule_bindings().len(), RULES.len());
    assert!(check_loot_owner_shape(
        "party",
        None,
        Some(1),
        Some("18446744073709551615")
    ));
    assert!(check_loot_owner_shape("character", Some("0"), None, None));
    assert!(!check_loot_owner_shape("party", Some("1"), Some(1), Some("2")));
    assert!(!check_loot_owner_shape("party", None, Some(1), None));
    assert!(!check_loot_owner_shape("character", Some("01"), None, None));
    assert!(!check_loot_owner_shape(
        "character",
        Some("18446744073709551616"),
        None,
        None
    ));
}

#[test]
fn shop_rule_can_return_a_full_grid_before_publication() {
    let signature = engine_rule("shop_entries").unwrap();
    assert!(matches!(
        signature.outputs[0].ty,
        RuleType::List { max_items: 2_048, .. }
    ));
}

#[test]
fn service_rules_expose_an_optional_item_state_id() {
    for name in ["service_outcome", "service_text_check"] {
        let signature = engine_rule(name).unwrap();
        let service = signature
            .inputs
            .iter()
            .find(|field| field.name == "service")
            .unwrap();
        let RuleType::OpenView { fields, .. } = &service.ty else {
            panic!("{name}: expected a service view");
        };
        let unseal_state = fields.iter().find(|field| field.name == "unseal_state").unwrap();
        assert_eq!(
            unseal_state.ty,
            RuleType::Optional {
                value: Box::new(RuleType::Integer { min: 1, max: 255 }),
            }
        );
    }
}

#[test]
fn compiled_npc_references_skip_absent_tables_and_reject_missing_rows() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let combat = compile(
        tables.get(npcs::NPC_COMBAT).unwrap(),
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\ncast_skill = 2\n",
    )
    .unwrap();
    let mut source = MemorySource::new()
        .with(MANIFEST_ID, common::manifest("1.4", &[], &[]))
        .with("tables/npc_combat.cstbl", combat.bytes);
    assert!(Profile::load(&source, &schema, &tables).is_ok());
    let skills = tables.get("skills").unwrap();
    source.insert(
        "tables/skills.cstbl",
        compile(skills, "tables/skills.csv", "id,name\n1,skill.s1\n")
            .unwrap()
            .bytes,
    );
    let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
    for part in [
        "tables/npc_combat.cstbl",
        "row 1.cast_skill",
        "missing key 2 in table skills",
    ] {
        assert!(error.contains(part), "{error}");
    }
    source.insert(
        "tables/skills.cstbl",
        compile(skills, "tables/skills.csv", "id,name\n2,skill.s2\n")
            .unwrap()
            .bytes,
    );
    assert!(Profile::load(&source, &schema, &tables).is_ok());
}

#[test]
fn compiled_shop_entries_must_fit_their_shop_layout() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let shops = compile(
        tables.get(SHOPS).unwrap(),
        "tables/shops.csv",
        "id,pages,page_size\n1,2,3\n",
    )
    .unwrap();
    let mut source = MemorySource::new()
        .with(MANIFEST_ID, common::manifest("1.4", &[], &[]))
        .with("tables/shops.cstbl", shops.bytes);
    for (page, place, invalid) in [(2, 0, Some("page")), (0, 3, Some("place")), (1, 2, None)] {
        let entries = compile(
            tables.get(SHOP_ITEMS).unwrap(),
            "tables/shop_items.csv",
            &format!("shop,item,page,place\n1,1,{page},{place}\n"),
        )
        .unwrap();
        source.insert("tables/shop_items.cstbl", entries.bytes);
        let loaded = Profile::load(&source, &schema, &tables);
        if let Some(column) = invalid {
            let error = loaded.unwrap_err().to_string();
            assert!(
                error.contains("tables/shop_items.cstbl")
                    && error.contains(&format!("row (1, {page}, {place}).{column}")),
                "{error}"
            );
        } else {
            loaded.unwrap();
        }
    }
}

#[test]
fn full_item_number_checks_keep_recipes_with_unknown_materials() {
    use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS};

    let tables = engine_tables().unwrap();
    let profile = Profile::load(
        &common::profile_with(&[("items", "variant_divisor=10")]),
        &profile_schema().unwrap(),
        &tables,
    )
    .unwrap();
    let make = |name, file, text| {
        let schema = tables.get(name).unwrap();
        let compiled = compile(schema, file, text).unwrap();
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap()
    };
    let items = make(ITEMS, "items.csv", "id,name,variant_set\n20,test.tool,3\n");
    let variants = make(ITEM_VARIANTS, "item_variants.csv", "id\n31\n");
    let shops = make(
        SHOP_ITEMS,
        "shop_items.csv",
        "shop,item,page,place\n1,21,0,0\n1,22,0,1\n",
    );
    let drops = make(
        DROP_ENTRIES,
        "drop_entries.csv",
        "table,index,kind,value,chance\n1,0,item,21,1\n1,1,item,22,1\n1,2,item,0,1\n1,3,produce,22,1\n",
    );
    let recipes = make(
        SERVICE_RECIPES,
        "service_recipes.toml",
        "[[row]]\nservice=1\nid=1\nmatch=[]\nmaterials=[{item=21,count=1},{item=22,count=1}]\ncost=0\nchance=1\nsuccess={outcome=1,target='keep',consume=[]}\nfailure={outcome=2,target='keep',consume=[]}",
    );
    for (name, table, expected) in [
        (SHOP_ITEMS, &shops, (false, "column item")),
        (DROP_ENTRIES, &drops, (false, "column value")),
        (SERVICE_RECIPES, &recipes, (true, "column materials[1].item")),
    ] {
        let mut diagnostics = Vec::new();
        validate_item_numbers(
            &profile,
            name,
            table,
            Some(&items),
            Some(&variants),
            |warning, message| {
                diagnostics.push((warning, message));
            },
        );
        let [(warning, message)] = diagnostics.as_slice() else {
            panic!("{diagnostics:?}")
        };
        assert_eq!(*warning, expected.0);
        assert!(
            message.contains(expected.1) && message.ends_with("unknown item number 22"),
            "{message}"
        );
    }
}

#[test]
fn isv_053_q_1440_party_range_from_defaults_to_bundle_and_accepts_taker() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = Profile::defaults(&schema, &tables);
    assert_eq!(defaults.str("ground.party_range_from"), Some("bundle"));
    let load = |value: &str| {
        let source = MemorySource::new()
            .with(MANIFEST_ID, common::manifest("1.4", &["items"], &[]))
            .with(ITEMS_FILE, format!("ground.party_range_from = {value}\n"));
        Profile::load(&source, &schema, &tables)
    };
    let profile = load("'taker'").unwrap();
    assert_eq!(profile.str("ground.party_range_from"), Some("taker"));
    assert_eq!(
        profile.origin("ground.party_range_from"),
        Some(&Origin::File(ITEMS_FILE.into()))
    );
    let error = load("'victim'").unwrap_err().to_string();
    assert!(error.contains("party_range_from"), "{error}");
}

#[test]
fn isv_051_q_1694_max_bundles_defaults_to_1000_and_is_bounded_by_the_zone_limit() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = Profile::defaults(&schema, &tables);
    assert_eq!(defaults.int("ground.max_bundles"), Some(1_000));
    let load = |value: &str| {
        let source = MemorySource::new()
            .with(MANIFEST_ID, common::manifest("1.4", &["items"], &[]))
            .with(ITEMS_FILE, format!("[ground]\nmax_bundles = {value}\n"));
        Profile::load(&source, &schema, &tables)
    };
    for value in [1, 3, 20_000] {
        let profile = load(&value.to_string()).unwrap();
        assert_eq!(profile.int("ground.max_bundles"), Some(value));
        assert_eq!(
            profile.origin("ground.max_bundles"),
            Some(&Origin::File(ITEMS_FILE.into()))
        );
    }
    // ISV-151 holds a zone to 20,000 bundles; zero would leave no room for any bundle.
    for value in ["0", "20001", "'many'"] {
        let error = load(value).unwrap_err().to_string();
        assert!(error.contains("max_bundles"), "{value}: {error}");
    }
}
