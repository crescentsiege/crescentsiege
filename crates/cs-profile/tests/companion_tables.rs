//! Acceptance for the shared companion table declarations.

#![allow(clippy::unwrap_used)]
use std::fmt::Write as _;

use cs_formats::table::{NoResolver, SourceOptions, Table, Value, compile_with_schema};
use cs_pack_core::Role;
use cs_profile::{
    MemorySource, Profile, compiled_table_id,
    engine::{
        companion_tables::*,
        engine_tables,
        items::ITEMS,
        npcs::{self, NPC_TEMPLATES},
        profile_schema,
        server::STATS,
    },
};

const AREAS: &str = include_str!("fixtures/complete-profile/tables/inventory_areas.toml");
const SERVICES: &str = include_str!("fixtures/complete-profile/tables/item_services.toml");
const MENUS: &str = include_str!("fixtures/complete-profile/tables/npc_menus.toml");
const FORMS: &str = include_str!("fixtures/complete-profile/tables/form_choices.toml");
const PROPS: &str = include_str!("fixtures/complete-profile/tables/item_props.toml");
const STATES: &str = include_str!("fixtures/complete-profile/tables/item_states.toml");
const CURRENCY_ROWS: &str = include_str!("fixtures/complete-profile/tables/currencies.toml");
const STAT_ROWS: &str = include_str!("fixtures/complete-profile/tables/stats.toml");

fn compiled(name: &str, source: &str) -> Vec<u8> {
    let engine = engine_tables().unwrap();
    compile_with_schema(
        engine.get(name).unwrap(),
        &format!("tables/{name}.toml"),
        source.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes
}

fn open(name: &str, source: &str) -> Table {
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    profile.tables().open(name, &compiled(name, source)).unwrap()
}

// T-ISV-01, T-ISV-08, T-ISV-11 and T-IXS-01: the data used by these windows
// and services loads with the declared framing and defaults.
#[test]
fn companion_rows_load_with_declared_records_and_defaults() {
    for (name, source, format, rows) in [
        (INVENTORY_AREAS, AREAS, 2, 5),
        (ITEM_SERVICES, SERVICES, 2, 1),
        (NPC_MENUS, MENUS, 2, 2),
        (FORM_CHOICES, FORMS, 1, 1),
    ] {
        assert_eq!(npcs::table_role(name), Some(Role::Both));
        let table = open(name, source);
        assert_eq!(table.format_version(), format, "{name}");
        assert_eq!(table.len(), rows, "{name}");
    }

    let areas = open(INVENTORY_AREAS, AREAS);
    let enabling_place = areas.get(2).unwrap().get("enabled_by").unwrap();
    assert_eq!(
        enabling_place.record_fields().unwrap().collect::<Vec<_>>(),
        [("area", &Value::UInt(1)), ("index", &Value::UInt(3))]
    );
    let forms = open(FORM_CHOICES, FORMS);
    assert_eq!(forms.get(8).unwrap().get("group"), Some(Value::UInt(0)));
    assert_eq!(forms.get(8).unwrap().get("cast_item"), Some(Value::UInt(1)));
}

#[test]
fn t_isv_081_compiled_table_conditions_are_available_in_the_profile() {
    let mut source = MemorySource::new().with(
        cs_profile::MANIFEST_ID,
        "name = 'test-conditions'\nversion = '1.0.0'\nprofile_api = '1.8'",
    );
    for (name, rows) in [(INVENTORY_AREAS, AREAS), (ITEM_SERVICES, SERVICES)] {
        source.insert(compiled_table_id(name), compiled(name, rows));
    }
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    for text in ["number > 0", "count = 1", "count > 1"] {
        assert!(profile.item_conditions().get(text).is_some(), "{text}");
    }

    source.insert(
        compiled_table_id(ITEM_SERVICES),
        compiled(ITEM_SERVICES, &SERVICES.replace("count > 1", "count >")),
    );
    let error = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
        .unwrap_err()
        .to_string();
    for part in [
        "tables/item_services.cstbl",
        "row key 1",
        "inputs[0].limit_when",
        "item condition",
    ] {
        assert!(error.contains(part), "{error}");
    }
}

// ISV-015, ISV-016 and T-ISV-04: shared properties, states and currency stats load from the registry.
#[test]
fn item_instance_and_currency_rows_load_with_declared_types_and_defaults() {
    for name in [ITEM_PROPS, ITEM_STATES, CURRENCIES] {
        assert_eq!(npcs::table_role(name), Some(Role::Both));
    }
    let props = open(ITEM_PROPS, PROPS);
    let prop = props.get(65_535).unwrap();
    assert_eq!(prop.get("label"), Some(Value::Null));
    assert_eq!(prop.get("shown"), Some(Value::Bool(false)));

    let states = open(ITEM_STATES, STATES);
    let state = states.get(1).unwrap();
    assert_eq!(state.get("tint"), Some(Value::UInt(0x80402010)));
    assert_eq!(state.get("label"), Some(Value::Null));
    assert_eq!(state.get("countdown"), Some(Value::Bool(false)));
    assert!(matches!(
        state.get("flags"),
        Some(Value::Flags(flags)) if flags.names().eq(["no_trade", "no_service"])
    ));

    let currencies = open(CURRENCIES, CURRENCY_ROWS);
    let currency = currencies.get(15).unwrap();
    assert_eq!(currency.get("icon"), Some(Value::Null));
    assert_eq!(currency.get("stat"), Some(Value::UInt(45)));
}

// T-TBL-01: reject over-limit rows, out-of-range keys and invalid column values.
#[test]
fn t_tbl_01_item_table_bounds_and_checks() {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let mut props = String::new();
    for id in 0..64 {
        write!(props, "[[row]]\nid = {id}\nkey = 'property_{id}'\n").unwrap();
    }
    assert_eq!(open(ITEM_PROPS, &props).len(), 64);
    props.push_str(PROPS);
    let error = profile
        .tables()
        .open(ITEM_PROPS, &compiled(ITEM_PROPS, &props))
        .unwrap_err()
        .to_string();
    assert!(error.contains("limit of 64 rows"), "{error}");

    for (name, rows, column) in [
        (ITEM_PROPS, PROPS.replace("65535", "65536"), "id"),
        (ITEM_STATES, STATES.replace("id = 1", "id = 0"), "id"),
        (ITEM_STATES, STATES.replace("id = 1", "id = 256"), "id"),
        (ITEM_STATES, STATES.replace("no_trade", "unknown"), "flags"),
        (
            ITEM_STATES,
            format!("{STATES}{}", STATES.replace("id = 1", "id = 255")),
            "key",
        ),
        (CURRENCIES, CURRENCY_ROWS.replace("id = 15", "id = 0"), "id"),
        (CURRENCIES, CURRENCY_ROWS.replace("id = 15", "id = 16"), "id"),
        (
            CURRENCIES,
            CURRENCY_ROWS.replace("stat = 45", "stat = 65536"),
            "stat",
        ),
    ] {
        let errors = compile_with_schema(
            tables.get(name).unwrap(),
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.column_name.as_deref() == Some(column)),
            "{errors:?}"
        );
    }
}

// T-ISV-04 and T-ISV-11: a currency stat and an unseal state must exist.
// ISV-081: companion table conditions resolve property names from the registered table.
#[test]
fn t_isv_item_table_references_resolve_in_a_complete_profile() {
    let areas = AREAS.replace("number > 0", "prop.fixture_quality > 0");
    let services = SERVICES.replace("preview = true", "preview = true\nunseal_state = 1");
    let mut source = MemorySource::new().with(
        cs_profile::MANIFEST_ID,
        "name = 'test-item-tables'\nversion = '1.0.0'\nprofile_api = '1.12'",
    );
    for (name, rows) in [
        (ITEM_PROPS, PROPS),
        (ITEM_STATES, STATES),
        (CURRENCIES, CURRENCY_ROWS),
        (STATS, STAT_ROWS),
        (INVENTORY_AREAS, &areas),
        (ITEM_SERVICES, &services),
    ] {
        source.insert(compiled_table_id(name), compiled(name, rows));
    }
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    assert!(
        profile
            .item_conditions()
            .get("prop.fixture_quality > 0")
            .is_some()
    );

    for (target, columns) in [
        (STATS, ["tables/currencies.cstbl", "column stat"]),
        (ITEM_STATES, ["tables/item_services.cstbl", "column unseal_state"]),
        (
            ITEM_PROPS,
            ["tables/inventory_areas.cstbl", "prop.fixture_quality"],
        ),
    ] {
        let id = compiled_table_id(target);
        let bytes = source.remove(&id).unwrap();
        let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
        for column in columns {
            assert!(error.contains(column), "{error}");
        }
        source.insert(id, bytes);
    }
}

#[test]
fn fms_001_rejects_explicit_stance_lists_outside_the_bounds() {
    let kinds = include_str!("fixtures/complete-profile/tables/companion_kinds.toml");
    let empty = kinds.replace("[\"watch\", \"rest\"]", "[]");
    let bytes = compiled(COMPANION_KINDS, &empty);
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    let error = profile.tables().open(COMPANION_KINDS, &bytes).unwrap_err();
    assert!(error.to_string().contains("at least one stance"), "{error}");

    let oversized = kinds.replace("\"watch\", \"rest\"", &["\"watch\""; 17].join(", "));
    let engine = engine_tables().unwrap();
    let error = compile_with_schema(
        engine.get(COMPANION_KINDS).unwrap(),
        "tables/companion_kinds.toml",
        oversized.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap_err();
    assert!(
        error
            .iter()
            .any(|problem| problem.column_name.as_deref() == Some("stances")),
        "{error:?}"
    );
}

#[test]
fn fms_001_null_stance_uses_the_first_accepted_stance() {
    let kinds = include_str!("fixtures/complete-profile/tables/companion_kinds.toml");
    let explicit_list = kinds.replace("stance = \"watch\"\n", "");
    let role_default = explicit_list.replace("stances = [\"watch\", \"rest\"]\n", "");
    for (source, guard_stance) in [(&explicit_list, "watch"), (&role_default, "hide")] {
        let table = open(COMPANION_KINDS, source);
        let mut rows = table.rows();
        let guard = rows.next().unwrap();
        let familiar = rows.next().unwrap();
        assert_eq!(guard.get("stance"), Some(Value::Null));
        assert_eq!(familiar.get("stance"), Some(Value::Null));
        assert_eq!(summon_stance(&guard), Ok(guard_stance));
        assert_eq!(summon_stance(&familiar), Ok("assist"));
    }
}

#[test]
fn fms_kind_stances_and_summon_targets_are_checked() {
    let kinds = include_str!("fixtures/complete-profile/tables/companion_kinds.toml");
    assert_eq!(npcs::table_role(COMPANION_KINDS), Some(Role::Both));
    let table = open(COMPANION_KINDS, kinds);
    assert_eq!(table.len(), 2);
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    for (invalid, column) in [
        (kinds.replace("\"watch\", \"rest\"", "\"assist\""), "stances"),
        (
            kinds.replace("stance = \"watch\"", "stance = \"guard\""),
            "stance",
        ),
        (kinds.replace("item = 9", ""), "item"),
    ] {
        let bytes = compiled(COMPANION_KINDS, &invalid);
        let error = profile.tables().open(COMPANION_KINDS, &bytes).unwrap_err();
        assert!(error.to_string().contains(column), "{error}");
    }
    let bytes = compiled(COMPANION_KINDS, kinds);
    assert!(
        profile
            .tables()
            .open(COMPANION_KINDS, bytes.get(..bytes.len() - 1).unwrap())
            .is_err()
    );

    let mut oversized = String::new();
    for id in 1..=4097 {
        writeln!(
            oversized,
            "[[row]]\nid={id}\nkey='guard_{id}'\nrole='guard'\ntemplate=7"
        )
        .unwrap();
    }
    let bytes = compiled(COMPANION_KINDS, &oversized);
    let error = profile.tables().open(COMPANION_KINDS, &bytes).unwrap_err();
    assert!(error.to_string().contains("limit of 4096"), "{error}");

    let templates = open(
        NPC_TEMPLATES,
        include_str!("fixtures/complete-profile/tables/npc_templates.toml"),
    );
    let items = include_str!("fixtures/complete-profile/tables/items.toml");
    for (item_rows, valid) in [
        (items.to_owned(), true),
        (
            items.replace("familiar = \"familiar\"", "familiar = \"egg\""),
            false,
        ),
    ] {
        let items = open(ITEMS, &item_rows);
        let result = validate_kind_references("kinds", COMPANION_KINDS, &table, |target, id| {
            Some(match target {
                NPC_TEMPLATES => templates.get(id),
                ITEMS => items.get(id),
                _ => None,
            })
        });
        assert_eq!(result.is_ok(), valid, "{result:?}");
    }

    let effects = cs_profile::engine::skill_server::SKILL_EFFECTS;
    for (id, error) in [(1, None), (2, Some("guard kind")), (3, Some("missing key"))] {
        let rows = format!("[[row]]\nskill=1\norder=0\nkind='summon'\ncompanion={id}");
        let effect = open(effects, &rows);
        let result = validate_kind_references("effects", effects, &effect, |target, id| {
            assert_eq!(target, COMPANION_KINDS);
            Some(table.get(id))
        });
        if let Some(error) = error {
            assert!(result.unwrap_err().to_string().contains(error));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn fms_150_profile_splits_shared_and_server_values() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let shared_file = "profile/companions.toml";
    let world_file = "profile/world/companions.toml";
    let shared = include_str!("fixtures/complete-profile/profile/companions.toml");
    let world = include_str!("fixtures/complete-profile/profile/world/companions.toml");
    let load = |shared_text: &str, world_text: &str| {
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='companions'\nversion='1.0.0'\nprofile_api='1.17'\n[parts]\nvalues=['companions', 'companions_world']",
            )
            .with(shared_file, shared_text)
            .with(world_file, world_text);
        Profile::load(&source, &schema, &tables)
    };
    let profile = load(shared, world).unwrap();
    assert_eq!(profile.get("familiars.slot"), Some(&1.into()));
    assert_eq!(profile.str("familiars.loot_supply"), Some("count > 0"));
    assert_eq!(profile.get("familiars.revive_hp"), Some(&10.into()));
    assert_eq!(profile.get("guards.max"), Some(&2.into()));
    assert_eq!(
        profile.get("companions.formation_offset"),
        Some(&cs_profile::ProfileValue::List(vec![
            (-2.0).into(),
            (-3.0).into()
        ]))
    );
    for invalid in [
        "[familiars]\nloot_supply='count >'",
        "[familiars]\nloot_supply='unknown_item_field = 1'",
        "[familiars]\nrevive_hp=10",
    ] {
        let error = load(invalid, world).unwrap_err().to_string();
        assert!(error.contains(shared_file), "{error}");
    }
    for invalid in [
        "[familiars]\nrevive_hp=0",
        "[familiars]\nslot=1",
        "[familiars]\nloot_supply='count > 0'",
        "[companions]\nformation_offset=[-2.0]",
        "[guards]\nmax=17",
    ] {
        let error = load(shared, invalid).unwrap_err().to_string();
        assert!(error.contains(world_file), "{error}");
    }
}

// ISV-081: every scalar column kind, flags and lists convert to condition values; read rows give the same.
#[test]
fn isv_081_condition_values_convert_from_table_columns() {
    use cs_profile::items::condition::Value as Cond;
    let convert = Cond::from_column;
    assert_eq!(convert(Value::Null), Some(Cond::Null));
    assert_eq!(convert(Value::Bool(true)), Some(Cond::Bool(true)));
    assert_eq!(convert(Value::Int(-7)), Some(Cond::Int(-7)));
    assert_eq!(
        convert(Value::UInt(u64::MAX)),
        Some(Cond::Int(i128::from(u64::MAX)))
    );
    assert_eq!(convert(Value::F32(1.5)), Some(Cond::Float(1.5)));
    assert_eq!(convert(Value::F64(-2.25)), Some(Cond::Float(-2.25)));
    assert_eq!(convert(Value::Str("a")), Some(Cond::Name("a")));
    assert_eq!(convert(Value::Text("t.b")), Some(Cond::Name("t.b")));
    assert_eq!(convert(Value::Asset("c/d")), Some(Cond::Name("c/d")));
    assert_eq!(
        convert(Value::Enum { index: 3, name: "e" }),
        Some(Cond::Name("e"))
    );
    assert_eq!(
        convert(Value::List(vec![Value::UInt(1), Value::Str("x")])),
        Some(Cond::List(vec![Cond::Int(1), Cond::Name("x")]))
    );

    let states = open(ITEM_STATES, STATES);
    let state = states.get(1).unwrap();
    assert_eq!(
        state.get("flags").and_then(convert),
        Some(Cond::List(vec![Cond::Name("no_trade"), Cond::Name("no_service")]))
    );
    assert_eq!(state.get("label").and_then(convert), Some(Cond::Null));
    assert_eq!(state.get("countdown").and_then(convert), Some(Cond::Bool(false)));
}
