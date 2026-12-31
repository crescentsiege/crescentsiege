use std::fmt::Write as _;

use cs_formats::table::{ColumnType, InputValue, NoResolver, ScalarType, Schema, SourceFormat, source};
use cs_profile::engine::{
    engine_tables,
    items::{ITEMS_PROFILE, ItemTableRole, PLUG_REFERENCE_HEIGHT, START_EQUIPMENT, table_role},
    profile_schema,
};
use cs_profile::{MemorySource, Profile, compiled_table_id, schema_file_id};

use super::*;
use crate::effects::random::Pcg32;

fn profile_source(options: &str, schemas: &[(&str, &str)]) -> MemorySource {
    let names = schemas.iter().map(|(name, _)| name).collect::<Vec<_>>();
    let mut source = MemorySource::new().with(
        "profile/profile.toml",
        format!("name = 'synthetic-items'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['items']\ntables = {names:?}\n"),
    ).with(ITEMS_PROFILE, options);
    for (name, schema) in schemas {
        source.insert(schema_file_id(name), *schema);
    }
    source
}

fn load_profile(source: &MemorySource) -> ItemProfile {
    ItemProfile::load(source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
}

fn compile(profile: &ItemProfile, name: &str, data: &str, format: SourceFormat) -> Vec<u8> {
    let extension = match format {
        SourceFormat::Toml => "toml",
        SourceFormat::Csv => "csv",
    };
    source::compile_format(
        profile.profile().tables().schema(name).unwrap(),
        &format!("tables/{name}.{extension}"),
        data.as_bytes(),
        format,
        &NoResolver,
        &source::SourceOptions {
            table_name: Some(name.to_owned()),
            ..Default::default()
        },
    )
    .unwrap_or_else(|errors| panic!("{errors:?}"))
    .bytes
}

fn add_table(source: &mut MemorySource, profile: &ItemProfile, name: &str, data: &str) {
    source.insert(
        compiled_table_id(name),
        compile(profile, name, data, SourceFormat::Toml),
    );
}

#[test]
fn t_itm_01_variant_resolution_and_shared_client_server_views() {
    let base_rows = r#"
[[row]]
id = 1000
name = 'item.one'
variant_set = 7
icon = 'icons/base.ktx2'
[[row]]
id = 2000
name = 'item.two'
variant_set = 7
[[row]]
id = 3000
name = 'item.three'
"#;
    let variant_rows = r#"
[[row]]
id = 7000
attack = 15
[[row]]
id = 7005
attack = 25
icon = 'icons/variant.ktx2'
"#;
    for (divisor, policy) in [(0, "unknown"), (1000, "unknown"), (1000, "base")] {
        let mut assets = profile_source(
            &format!("variant_divisor = {divisor}\nmissing_variant = '{policy}'"),
            &[],
        );
        let profile = load_profile(&assets);
        add_table(&mut assets, &profile, ITEMS, base_rows);
        if divisor == 0 {
            assets.insert(compiled_table_id(ITEM_VARIANTS), b"ignored bytes".to_vec());
        } else {
            add_table(&mut assets, &profile, ITEM_VARIANTS, variant_rows);
        }
        let client = ItemCatalog::open(profile.clone(), &assets, ItemAudience::Client).unwrap();
        let server = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
        let resolve = |id| client.resolve(id);
        let plain = resolve(3000).unwrap();
        assert_eq!((plain.id(), plain.base(), plain.variant()), (3000, 3000, None));
        for id in [0, 3005, 4005, u32::MAX] {
            assert!(resolve(id).is_none(), "{id}");
        }
        if divisor == 0 {
            assert_eq!(
                resolve(1000).unwrap().get("icon"),
                Some(ItemValue::Asset("icons/base.ktx2"))
            );
            assert_eq!(resolve(1000).unwrap().variant(), None);
            assert!(resolve(1005).is_none());
        } else {
            assert_eq!(resolve(1000).unwrap().variant(), Some(0));
            assert_eq!(
                resolve(1000).unwrap().get("icon"),
                Some(ItemValue::Asset("icons/base.ktx2"))
            );
            for id in [1005, 2005] {
                let item = resolve(id).unwrap();
                assert_eq!((item.id(), item.base(), item.variant()), (id, id - 5, Some(5)));
                assert_eq!(item.get("attack"), Some(ItemValue::Int(25)));
                assert_eq!(item.get("icon"), Some(ItemValue::Asset("icons/variant.ktx2")));
            }
            if policy == "base" {
                let absent_variant = resolve(1006).unwrap();
                assert_eq!(absent_variant.variant(), None);
                assert_eq!(absent_variant.get("icon"), Some(ItemValue::Null));
                assert_eq!(absent_variant.get("attack"), Some(ItemValue::Int(0)));
            } else {
                assert!(resolve(1006).is_none());
            }
        }

        let mut rng = Pcg32::new(21, 0);
        let offsets = [0, 5, 6, 999];
        for _ in 0..1000 {
            let n = rng.integer(5) * 1000 + offsets[rng.integer(4) as usize];
            let values = |item: ItemView<'_>| format!("{:?}", item.columns().collect::<Vec<_>>());
            assert_eq!(
                client.resolve(n).map(values),
                server.resolve(n).map(values),
                "{n}"
            );
        }
        assert!(client.resolve_for_client(999).is_none());
        assert!(client.resolve_for_client(999).is_none());
        assert_eq!(*client.warned_unknown.lock().unwrap(), HashSet::from([999]));
        let equipped = client.equipment([(0, 1000), (1, 9000), (2, 1000)]);
        assert_eq!(equipped.keys().copied().collect::<Vec<_>>(), ["right_hand"]);
    }
}

#[test]
fn t_itm_01_empty_profile_and_largest_variant_key() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = ItemProfile::from_profile(Profile::defaults(&schema, &tables), &tables).unwrap();
    let empty = ItemCatalog::open(defaults, &MemorySource::new(), ItemAudience::Client).unwrap();
    assert!(empty.resolve(1).is_none());
    assert!(empty.item_look(1, 1).is_none());
    assert_eq!(
        empty
            .slots()
            .iter()
            .map(|slot| (slot.id, slot.key.as_str(), slot.shown))
            .collect::<Vec<_>>(),
        [(0, "right_hand", true), (1, "left_hand", true)]
    );

    let mut assets = profile_source("variant_divisor = 65536", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        "[[row]]\nid = 4294901760\nname = 'item.last'\nvariant_set = 65535",
    );
    add_table(
        &mut assets,
        &profile,
        ITEM_VARIANTS,
        "[[row]]\nid = 4294967295\nattack = 1",
    );
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    let item = catalog.resolve(u32::MAX).unwrap();
    assert_eq!(item.variant(), Some(65535));
    assert_eq!(item.get("attack"), Some(ItemValue::Int(1)));
}

#[test]
fn t_itm_02_all_item_columns_compile_from_toml_and_csv() {
    let assets = profile_source("variant_divisor = 1000", &[]);
    let profile = load_profile(&assets);
    let items = [
        ("id", "1000", "1000"),
        ("name", "'item.base'", "item.base"),
        ("description", "'item.description'", "item.description"),
        ("icon", "'icons/test.ktx2'", "icons/test.ktx2"),
        ("category", "'weapon'", "weapon"),
        ("kind", "65535", "65535"),
        ("variant_set", "7", "7"),
        ("model", "42", "42"),
        ("slots", "[0]", "0"),
        ("blocks", "[1]", "1"),
        ("grade", "255", "255"),
        ("stack_max", "2147483647", "2147483647"),
        ("weight", "4294967295", "4294967295"),
        ("carry_weight", "4294967295", "4294967295"),
        ("price", "9223372036854775807", "9223372036854775807"),
        ("durability_max", "4294967295", "4294967295"),
        ("server_durability", "4294967295", "4294967295"),
        ("races", "[0, 65535]", "0;65535"),
        ("classes", "[0, 65535]", "0;65535"),
        ("level_min", "1", "1"),
        ("level_max", "65535", "65535"),
        ("attack", "-2147483648", "-2147483648"),
        ("defence", "2147483647", "2147483647"),
        ("attack_interval", "60.0", "60.0"),
        ("reach", "100.0", "100.0"),
        ("glow_effect", "1", "1"),
        ("trail_colour", "[0, 1, 254, 255]", "0;1;254;255"),
        ("hit_effect", "2", "2"),
        ("effect_plug", "'fx/test.csfxplug'", "fx/test.csfxplug"),
        ("effect_plug_gated", "true", "true"),
        (
            "effect_plug_left",
            "'fx/test_left.csfxplug'",
            "fx/test_left.csfxplug",
        ),
        ("swing_sound", "10", "10"),
        ("struck_sound", "11", "11"),
        ("use_skill", "4294967295", "4294967295"),
        (
            "flags",
            "['no_trade','no_store_merge']",
            "no_trade|no_store_merge",
        ),
        ("capacity", "1024", "1024"),
        ("use_consume", "4294967295", "4294967295"),
        ("use_cooldown", "86400.0", "86400.0"),
        ("cooldown_group", "65535", "65535"),
        ("use_dead", "true", "true"),
        ("wear", "'attack'", "attack"),
        ("lifetime", "4294967295", "4294967295"),
        ("sell_mode", "255", "255"),
        ("familiar", "'egg'", "egg"),
        ("familiar_kind", "65535", "65535"),
        ("familiar_food", "10000", "10000"),
    ];
    let variants = [
        ("id", "7001", "7001"),
        ("name", "'item.variant'", "item.variant"),
        ("name_mode", "'replace'", "replace"),
        ("upgrade", "99", "99"),
        ("rarity", "255", "255"),
        ("grade", "255", "255"),
        ("icon", "'icons/variant.ktx2'", "icons/variant.ktx2"),
        ("model", "43", "43"),
        ("attack", "-2147483648", "-2147483648"),
        ("defence", "2147483647", "2147483647"),
        ("durability_max", "4294967295", "4294967295"),
        ("level_min", "65535", "65535"),
        ("level_max", "65535", "65535"),
        ("interval_percent", "10000", "10000"),
        ("price_factor", "1000.0", "1000.0"),
        ("glow_effect", "1", "1"),
        ("trail_colour", "[0, 1, 254, 255]", "0;1;254;255"),
        ("hit_effect", "2", "2"),
        ("effect_plug", "'fx/variant.csfxplug'", "fx/variant.csfxplug"),
        ("effect_plug_gated", "true", "true"),
        (
            "effect_plug_left",
            "'fx/variant_left.csfxplug'",
            "fx/variant_left.csfxplug",
        ),
        ("flags", "['no_sell','no_store']", "no_sell|no_store"),
    ];
    let slots = [
        ("id", "31", "31"),
        ("key", "'outer'", "outer"),
        ("label", "'equipment.outer'", "equipment.outer"),
        ("role", "'costume'", "costume"),
        ("part_slot", "'upper'", "upper"),
        ("covers", "[0, 1]", "0;1"),
        (
            "companions",
            "[{ part_slot = 'lower', offset = 1000 }, { part_slot = 'feet', offset = 100000 }]",
            "",
        ),
        ("shown", "false", "false"),
        ("armour_sound", "'upper'", "upper"),
    ];
    let looks = [
        ("id", "4294967295", "4294967295"),
        ("model", "42", "42"),
        ("body", "65535", "65535"),
        ("part", "'parts/test.part.glb'", "parts/test.part.glb"),
        ("plug", "'plugs/test.csplug'", "plugs/test.csplug"),
        ("hides", "['lower', 'hair']", "lower;hair"),
    ];
    let mut assets = assets;
    for (name, columns) in [
        (ITEMS, &items[..]),
        (ITEM_VARIANTS, &variants),
        (EQUIPMENT_SLOTS, &slots),
        (ITEM_LOOKS, &looks),
    ] {
        let mut toml = String::from("[[row]]\n");
        for (name, value, _) in columns {
            writeln!(&mut toml, "{name} = {value}").unwrap();
        }
        let csv = format!(
            "{}\n{}\n",
            columns
                .iter()
                .map(|(name, _, _)| *name)
                .collect::<Vec<_>>()
                .join(","),
            columns
                .iter()
                .map(|(_, _, value)| *value)
                .collect::<Vec<_>>()
                .join(","),
        );
        assert_eq!(
            profile.profile().tables().schema(name).unwrap().columns().len(),
            columns.len()
        );
        if name == EQUIPMENT_SLOTS {
            toml.push_str("[[row]]\nid = 0\nkey = 'main'\nrole = 'right_hand'\n[[row]]\nid = 1\nkey = 'off'\nrole = 'left_hand'\n");
        }
        let bytes = compile(&profile, name, &toml, SourceFormat::Toml);
        if name == EQUIPMENT_SLOTS {
            // TBL-021: `companions` is a list of records, which has no CSV form, so the table is written in TOML.
            let errors = source::compile_format(
                profile.profile().tables().schema(name).unwrap(),
                "tables/equipment_slots.csv",
                csv.as_bytes(),
                SourceFormat::Csv,
                &NoResolver,
                &source::SourceOptions::default(),
            )
            .unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|error| error.to_string().contains("companions")),
                "{errors:?}"
            );
        } else {
            assert_eq!(bytes, compile(&profile, name, &csv, SourceFormat::Csv));
        }
        assets.insert(compiled_table_id(name), bytes);
    }
    add_table(
        &mut assets,
        &profile,
        "effects",
        "[[row]]\nid = 1\neffect = 'fx/test.csglow'\n[[row]]\nid = 2\neffect = 'fx/test.cseffect'",
    );
    let client = ItemCatalog::open(profile.clone(), &assets, ItemAudience::Client).unwrap();
    assert_eq!(
        client
            .item_look(42, 65535)
            .unwrap()
            .hides
            .iter()
            .collect::<Vec<_>>(),
        ["lower", "hair"]
    );
    assert_eq!(client.slots().by_key("outer").unwrap().covers, [0, 1]);
    assert_eq!(
        client.slots().by_key("outer").unwrap().companions,
        [
            SlotCompanion {
                part_slot: "lower".into(),
                offset: 1000,
            },
            SlotCompanion {
                part_slot: "feet".into(),
                offset: 100_000,
            },
        ]
    );
    assert!(client.slots().by_key("main").unwrap().companions.is_empty());
    let item = client.resolve(1001).unwrap();
    assert_eq!(item.get("name"), Some(ItemValue::Text("item.variant")));
    assert_eq!(item.get("glow_effect"), Some(ItemValue::UInt(1)));
    assert_eq!(item.get("effect_plug_gated"), Some(ItemValue::Bool(true)));
    assert_eq!(
        item.get("effect_plug_left"),
        Some(ItemValue::Asset("fx/variant_left.csfxplug"))
    );
    let server = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    assert!(server.item_look(42, 65535).is_none());
    assert_eq!(table_role(ITEMS), Some(ItemTableRole::Both));
    assert_eq!(table_role(ITEM_LOOKS), Some(ItemTableRole::Client));
}

#[test]
fn t_itm_02_invalid_rows_name_file_key_and_column() {
    let base = |id, extra| format!("[[row]]\nid = {id}\nname = 'item.test'\n{extra}\n");
    let effect_rows =
        "[[row]]\nid = 1\neffect = 'fx/test.csglow'\n[[row]]\nid = 2\neffect = 'fx/test.cseffect'";
    let slot = |id, key, extra| format!("[[row]]\nid = {id}\nkey = '{key}'\n{extra}\n");
    let look = |id, extra| format!("[[row]]\nid = {id}\nmodel = 17\n{extra}\n");
    for (name, rows, key, column) in [
        (ITEMS, base(1001, ""), 1001, "id"),
        (ITEMS, base(1000, "slots = [2]"), 1000, "slots"),
        (ITEMS, base(1000, "blocks = [2]"), 1000, "blocks"),
        (ITEMS, base(1000, "slots = [0]\nblocks = [0]"), 1000, "blocks"),
        (ITEMS, base(1000, "hit_effect = 1"), 1000, "hit_effect"),
        (ITEMS, base(1000, "glow_effect = 2"), 1000, "glow_effect"),
        (
            ITEMS,
            base(1000, "familiar = 'familiar'\nstack_max = 2"),
            1000,
            "stack_max",
        ),
        (
            ITEMS,
            base(1000, "effect_plug = 'fx/wrong.cseffect'"),
            1000,
            "effect_plug",
        ),
        // ITM-081 (Q-1878): the left-hand effect plug is a `.csfxplug`, in both tables.
        (
            ITEMS,
            base(1000, "effect_plug_left = 'fx/wrong.cseffect'"),
            1000,
            "effect_plug_left",
        ),
        (
            ITEM_VARIANTS,
            "[[row]]\nid = 1001\neffect_plug_left = 'fx/wrong.cseffect'".into(),
            1001,
            "effect_plug_left",
        ),
        (
            ITEM_VARIANTS,
            "[[row]]\nid = 1001\nhit_effect = 1".into(),
            1001,
            "hit_effect",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "hand0", "role = 'right_hand'") + &slot(1, "hand1", "role = 'right_hand'"),
            1,
            "role",
        ),
        (EQUIPMENT_SLOTS, slot(0, "h", "") + &slot(1, "h", ""), 1, "key"),
        (EQUIPMENT_SLOTS, slot(0, "Wrong", ""), 0, "key"),
        (EQUIPMENT_SLOTS, slot(0, "body", "role = 'body'"), 0, "part_slot"),
        (
            EQUIPMENT_SLOTS,
            slot(0, "body", "role = 'body'\npart_slot = 'bad'"),
            0,
            "part_slot",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "off", "role = 'left_hand'\npart_slot = 'upper'"),
            0,
            "part_slot",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "other", "covers = [1]") + &slot(1, "covered", ""),
            0,
            "covers",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "outer", "role = 'costume'\ncovers = [1]"),
            0,
            "covers",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "outer", "role = 'costume'\ncovers = [0]"),
            0,
            "covers",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(0, "a", "armour_sound = 'upper'") + &slot(1, "b", "armour_sound = 'upper'"),
            1,
            "armour_sound",
        ),
        // ITM-031 (Q-2609): companions only on costume rows, each naming a known part slot, none twice nor the
        // row's own part slot.
        (
            EQUIPMENT_SLOTS,
            slot(
                0,
                "torso",
                "role = 'body'\npart_slot = 'upper'\ncompanions = [{ part_slot = 'lower', offset = 1000 }]",
            ),
            0,
            "companions",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(
                0,
                "outer",
                "role = 'costume'\npart_slot = 'upper'\ncompanions = [{ part_slot = 'tail', offset = 1000 }]",
            ),
            0,
            "companions",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(
                0,
                "outer",
                "role = 'costume'\npart_slot = 'upper'\ncompanions = [{ part_slot = 'upper', offset = 1000 }]",
            ),
            0,
            "companions",
        ),
        (
            EQUIPMENT_SLOTS,
            slot(
                0,
                "outer",
                "role = 'costume'\npart_slot = 'upper'\ncompanions = [{ part_slot = 'lower', offset = 1000 }, { part_slot = 'lower', offset = 2000 }]",
            ),
            0,
            "companions",
        ),
        (
            ITEM_LOOKS,
            look(10, "part = 'a.part.glb'") + &look(11, "part = 'b.part.glb'"),
            11,
            "body",
        ),
        (ITEM_LOOKS, look(10, ""), 10, "part"),
        (
            ITEM_LOOKS,
            look(10, "part = 'a.part.glb'\nhides = ['missing']"),
            10,
            "hides",
        ),
    ] {
        let mut assets = profile_source("variant_divisor = 1000", &[]);
        let profile = load_profile(&assets);
        add_table(&mut assets, &profile, "effects", effect_rows);
        add_table(&mut assets, &profile, name, &rows);
        let error = ItemCatalog::open(profile, &assets, ItemAudience::Client)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!(
                "tables/{name}.cstbl: table {name}, row key {key}, column {column}"
            )),
            "{error}"
        );
    }

    let mut assets = profile_source("variant_divisor = 1000000", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        &base(1_000_000, "variant_set = 65535"),
    );
    let error = ItemCatalog::open(profile, &assets, ItemAudience::Server)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("tables/items.cstbl: table items, row key 1000000, column variant_set"),
        "{error}"
    );
}

#[test]
fn t_itm_02_item_look_body_fallback_and_non_weapon_warning() {
    let mut assets = profile_source("", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        ITEM_LOOKS,
        r#"
[[row]]
id = 5
model = 9
part = 'generic.part.glb'
[[row]]
id = 6
model = 9
body = 2
part = 'exact.part.glb'
[[row]]
id = 7
model = 11
body = 2
plug = 'only.csplug'
"#,
    );
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        "[[row]]\nid = 5\nname = 'item.other'\ntrail_colour = [1,2,3,4]",
    );
    let table = profile.profile().tables().open_from(&assets, ITEMS).unwrap();
    let mut warnings = Vec::new();
    validate_tables(
        &profile,
        ItemTables {
            items: Some(&table),
            ..ItemTables::default()
        },
        ItemAudience::Client,
        |error| warnings.push(error.to_string()),
    )
    .unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("tables/items.cstbl: table items, row key 5, column trail_colour"));
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Client).unwrap();
    assert_eq!(catalog.item_look(9, 2).unwrap().part, Some("exact.part.glb"));
    assert_eq!(catalog.item_look(9, 3).unwrap().part, Some("generic.part.glb"));
    assert!(catalog.item_look(11, 3).is_none());
    assert!(catalog.item_look(42, 2).is_none());
}

#[test]
fn t_itm_02_variant_visual_warning_only_without_weapon_users() {
    // ITM-011 (Q-968): a variant row's glow or trail warns only when no weapon or shield uses its set.
    let mut assets = profile_source("variant_divisor = 1000", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        r#"
[[row]]
id = 1000
name = 'item.sword'
category = 'weapon'
variant_set = 1
[[row]]
id = 2000
name = 'item.coat'
category = 'armour'
variant_set = 1
[[row]]
id = 3000
name = 'item.boots'
category = 'armour'
variant_set = 2
"#,
    );
    add_table(
        &mut assets,
        &profile,
        ITEM_VARIANTS,
        "[[row]]\nid = 1001\ntrail_colour = [1,2,3,4]\n[[row]]\nid = 2001\ntrail_colour = [1,2,3,4]\n[[row]]\nid = 3001\ntrail_colour = [1,2,3,4]",
    );
    let items = profile.profile().tables().open_from(&assets, ITEMS).unwrap();
    let variants = profile
        .profile()
        .tables()
        .open_from(&assets, ITEM_VARIANTS)
        .unwrap();
    let mut warnings = Vec::new();
    validate_tables(
        &profile,
        ItemTables {
            items: Some(&items),
            variants: Some(&variants),
            ..ItemTables::default()
        },
        ItemAudience::Client,
        |error| warnings.push(error.to_string()),
    )
    .unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("row key 2001, column trail_colour"))
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("row key 3001, column trail_colour"))
    );
    assert!(!warnings.iter().any(|warning| warning.contains("row key 1001")));
}

// Tests declare real TBL-011 extensions through profile schema files.
fn schema_text(schema: &Schema) -> String {
    fn input_text(input: &InputValue) -> String {
        match input {
            InputValue::Str(s) => format!("{s:?}"),
            InputValue::Int(n) => n.to_string(),
            InputValue::Float(n) => format!("{n:?}"),
            InputValue::Bool(b) => b.to_string(),
            InputValue::List(list) => {
                format!("[{}]", list.iter().map(input_text).collect::<Vec<_>>().join(", "))
            }
            InputValue::Null => unreachable!(),
        }
    }
    let mut text = String::new();
    for col in schema.columns() {
        writeln!(
            &mut text,
            "[[column]]\nname = {:?}\ntype = {:?}\nkey = {}\nnullable = {}\n",
            col.name,
            col.ty.to_string(),
            col.key,
            col.nullable,
        )
        .unwrap();
        if let Some(default) = &col.default {
            writeln!(&mut text, "default = {}", input_text(default)).unwrap();
        }
        if let ColumnType::List { max_items, .. } = col.ty {
            writeln!(&mut text, "max_items = {max_items}").unwrap();
        }
        match col.ty.item() {
            ScalarType::Int { min, max, .. } => {
                if let Some(min) = min {
                    writeln!(&mut text, "min = {min}").unwrap();
                }
                if let Some(max) = max {
                    writeln!(&mut text, "max = {max}").unwrap();
                }
            }
            ScalarType::Float { min, max, .. } => {
                if let Some(min) = min {
                    writeln!(&mut text, "min = {min:?}").unwrap();
                }
                if let Some(max) = max {
                    writeln!(&mut text, "max = {max:?}").unwrap();
                }
            }
            ScalarType::String { max_len } => writeln!(&mut text, "max_len = {max_len}").unwrap(),
            ScalarType::Enum { values } | ScalarType::Flags { values } => {
                writeln!(&mut text, "values = {values:?}").unwrap()
            }
            ScalarType::Asset { kinds } => writeln!(&mut text, "kinds = {kinds:?}").unwrap(),
            ScalarType::Ref { table, key_type } => {
                writeln!(&mut text, "table = {table:?}\nkey_type = {:?}", key_type.name()).unwrap()
            }
            _ => {}
        }
    }
    text
}

fn options_with_extension(options: &str, base: &[(&str, &str)], variants: &[(&str, &str)]) -> MemorySource {
    let engine = engine_tables().unwrap();
    let extended = |name, extra: &[(&str, &str)]| {
        let mut text = schema_text(engine.get(name).unwrap());
        for (column, attributes) in extra {
            writeln!(&mut text, "[[column]]\nname = {column:?}\n{attributes}").unwrap();
        }
        text
    };
    profile_source(
        options,
        &[
            (ITEMS, &extended(ITEMS, base)),
            (ITEM_VARIANTS, &extended(ITEM_VARIANTS, variants)),
        ],
    )
}

#[test]
fn t_itm_03_combines_engine_and_profile_columns() {
    let integer = "type = 'i8'\ndefault = 0";
    let bounded = "type = 'i8'\nmin = -50\nmax = 50\ndefault = 0";
    let nullable = "type = 'string'\nnullable = true";
    let string = "type = 'string'\ndefault = 'neutral'";
    let shared = [
        ("keep", integer),
        ("take", integer),
        ("additive", integer),
        ("bounded", bounded),
        ("if_base", integer),
        ("if_negative", integer),
        ("pct", integer),
        ("over", nullable),
        ("over_default", string),
    ];
    let mut base = shared.to_vec();
    base.push(("base_only", integer));
    let mut variants = shared.to_vec();
    variants.push(("variant_only", "type = 'u16'\ndefault = 95"));
    let mut assets = options_with_extension(
        r#"
variant_divisor = 1000
[combine]
keep = 'base'
take = 'variant'
additive = 'add'
bounded = 'add'
if_base = 'add_if_base'
if_negative = 'add_if_negative'
pct = 'percent'
over = 'override'
over_default = 'override'
[requirements]
might = 'base_only'
"#,
        &base,
        &variants,
    );
    let profile = load_profile(&assets);
    assert_eq!(
        profile.requirements().get("might").map(String::as_str),
        Some("base_only")
    );
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        r#"
[[row]]
id = 1000
name = 'item.one'
variant_set = 1
grade = 252
attack = 2147483647
defence = -2147483648
durability_max = 4294967295
attack_interval = 60.0
price = 9223372036854775807
level_min = 0
level_max = 65535
icon = 'base.ktx2'
effect_plug = 'base.csfxplug'
effect_plug_gated = true
flags = ['no_trade', 'no_drop']
base_only = 25
keep = 127
take = -128
additive = 127
bounded = 50
if_base = 0
if_negative = -127
pct = -7
over = 'base'
over_default = 'base'
[[row]]
id = 2000
name = 'item.two'
variant_set = 2
price = 3
if_base = -127
if_negative = 127
additive = -128
bounded = -50
pct = 7
[[row]]
id = 3000
name = 'item.three'
take = 30
"#,
    );
    add_table(
        &mut assets,
        &profile,
        ITEM_VARIANTS,
        r#"
[[row]]
id = 1000
attack = 1
defence = -1
durability_max = 1
grade = 4
upgrade = 7
rarity = 5
interval_percent = 150
price_factor = 1
level_min = 5
level_max = 1
effect_plug = 'variant.csfxplug'
effect_plug_gated = false
flags = ['no_sell', 'no_drop']
keep = -128
take = 127
additive = 127
bounded = 50
if_base = 54
if_negative = -5
pct = 50
variant_only = 65535
[[row]]
id = 2000
price_factor = 0.5
additive = -128
bounded = -50
if_base = -5
if_negative = 1
pct = -50
over = 'variant'
over_default = 'variant'
"#,
    );
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    let item = catalog.resolve(1000).unwrap();
    for (column, value) in [
        ("id", ItemValue::UInt(1000)),
        ("base", ItemValue::UInt(1000)),
        ("variant", ItemValue::UInt(0)),
        ("grade", ItemValue::UInt(255)),
        ("attack", ItemValue::Int(i64::from(i32::MAX))),
        ("defence", ItemValue::Int(i64::from(i32::MIN))),
        ("durability_max", ItemValue::UInt(u64::from(u32::MAX))),
        ("attack_interval", ItemValue::F32(90.0)),
        ("price", ItemValue::UInt(i64::MAX as u64)),
        ("level_min", ItemValue::UInt(0)),
        ("level_max", ItemValue::UInt(65535)),
        ("icon", ItemValue::Asset("base.ktx2")),
        ("effect_plug", ItemValue::Asset("variant.csfxplug")),
        ("effect_plug_gated", ItemValue::Bool(false)),
        ("upgrade", ItemValue::UInt(7)),
        ("rarity", ItemValue::UInt(5)),
        ("base_only", ItemValue::Int(25)),
        ("variant_only", ItemValue::UInt(65535)),
        ("keep", ItemValue::Int(127)),
        ("take", ItemValue::Int(127)),
        ("additive", ItemValue::Int(127)),
        ("bounded", ItemValue::Int(50)),
        ("if_base", ItemValue::Int(0)),
        ("if_negative", ItemValue::Int(-128)),
        ("pct", ItemValue::Int(-3)),
        ("over", ItemValue::Str("base")),
        ("over_default", ItemValue::Str("base")),
    ] {
        assert_eq!(item.get(column), Some(value), "{column}");
    }
    let Some(ItemValue::Flags(flags)) = item.get("flags") else {
        panic!("flags missing")
    };
    assert_eq!(
        flags.names().collect::<Vec<_>>(),
        ["no_trade", "no_sell", "no_drop"]
    );
    let item = catalog.resolve(2000).unwrap();
    for (column, value) in [
        ("price", ItemValue::UInt(1)),
        ("additive", ItemValue::Int(-128)),
        ("bounded", ItemValue::Int(-50)),
        ("if_base", ItemValue::Int(-128)),
        ("if_negative", ItemValue::Int(127)),
        ("pct", ItemValue::Int(-3)),
        ("over", ItemValue::Str("variant")),
        ("over_default", ItemValue::Str("variant")),
    ] {
        assert_eq!(item.get(column), Some(value), "{column}");
    }
    let item = catalog.resolve(3000).unwrap();
    assert_eq!(item.variant(), None);
    assert_eq!(item.get("take"), Some(ItemValue::Int(0)));
    assert_eq!(item.get("variant_only"), Some(ItemValue::UInt(95)));
    assert_eq!(item.get("upgrade"), Some(ItemValue::UInt(0)));
    assert_eq!(item.get("interval_percent"), Some(ItemValue::UInt(100)));
    assert_eq!(item.get("unknown_column"), None);
}

#[test]
fn t_itm_03_incompatible_profile_columns_name_file_and_key() {
    let string = "type = 'string'\nnullable = true";
    for (config, variant_type, reason) in [
        ("", string, "requires a combination mode"),
        ("[combine]\nshared = 'add'", string, "requires a numeric column"),
        (
            "[combine]\nshared = 'override'",
            "type = 'u8'\nnullable = true",
            "different types",
        ),
    ] {
        let source = options_with_extension(config, &[("shared", string)], &[("shared", variant_type)]);
        let error = ItemProfile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("profile/items.toml: key `combine.shared`"),
            "{error}"
        );
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn t_itm_03_structured_options_and_upgrade_glow_in_view() {
    let mut source = profile_source(
        r#"
variant_divisor = 1000
characters.start_equipment = 'none'
[[upgrade_glows]]
min_upgrade = 2
glow_effect = 1
trail_colour = [1,2,3,4]
[[upgrade_glows]]
min_upgrade = 7
glow_effect = 2
"#,
        &[],
    );
    source.insert(
        "profile/profile.toml",
        "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['items', 'looks']",
    );
    source.insert(
        "profile/looks.toml",
        "plug_reference_height = 2.0\n[[wear_overlays]]\nat_most = 0.5\ntexture = 'test.ktx2'",
    );
    let profile = load_profile(&source);
    assert_eq!(profile.profile().str(START_EQUIPMENT), Some("none"));
    assert_eq!(profile.profile().float(PLUG_REFERENCE_HEIGHT), Some(2.0));
    assert_eq!(profile.wear_overlays()[0].texture, "test.ktx2");
    add_table(
        &mut source,
        &profile,
        ITEMS,
        "[[row]]\nid = 1000\nname = 'item.test'\ncategory = 'weapon'\nvariant_set = 1",
    );
    add_table(
        &mut source,
        &profile,
        ITEM_VARIANTS,
        "[[row]]\nid = 1000\nupgrade = 2\n[[row]]\nid = 1001\nupgrade = 8",
    );
    add_table(
        &mut source,
        &profile,
        "effects",
        "[[row]]\nid = 1\neffect = 'test.csglow'\n[[row]]\nid = 2\neffect = 'test.csglow'",
    );
    let catalog = ItemCatalog::open(profile, &source, ItemAudience::Client).unwrap();
    assert_eq!(
        catalog.resolve(1000).unwrap().get("glow_effect"),
        Some(ItemValue::UInt(1))
    );
    assert_eq!(
        catalog.resolve(1000).unwrap().get("trail_colour"),
        Some(ItemValue::List(vec![
            Value::UInt(1),
            Value::UInt(2),
            Value::UInt(3),
            Value::UInt(4)
        ]))
    );
    assert_eq!(
        catalog.resolve(1001).unwrap().get("glow_effect"),
        Some(ItemValue::UInt(2))
    );
    assert_eq!(
        catalog.resolve(1001).unwrap().get("trail_colour"),
        Some(ItemValue::Null)
    );

    let invalid = profile_source("variant_divisor = 1", &[]);
    let error = ItemProfile::load(&invalid, &profile_schema().unwrap(), &engine_tables().unwrap())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("profile/items.toml: key `variant_divisor`"),
        "{error}"
    );
}

// ITM-084: NPCs and monsters are dressed with their template's hand items in the slots whose roles are the
// hands, so their hit effects come from those items as players' do.
// ITM-020 and ITM-081 (Q-1878): a variant's `effect_plug_left` is taken with its `effect_plug`, as the gate is: a
// variant that names an effect plug gives its own left-hand plug, null or not; one that names none keeps the base's.
#[test]
fn itm_081_a_variants_left_hand_effect_plug_is_taken_with_its_effect_plug() {
    let mut assets = profile_source("variant_divisor = 10", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        ITEMS,
        "[[row]]\nid = 10\nname = 'item.base'\nvariant_set = 1\neffect_plug = 'base.csfxplug'\n\
         effect_plug_left = 'base_left.csfxplug'\n\
         [[row]]\nid = 20\nname = 'item.right_only'\neffect_plug = 'right.csfxplug'",
    );
    add_table(
        &mut assets,
        &profile,
        ITEM_VARIANTS,
        "[[row]]\nid = 10\n\
         [[row]]\nid = 11\neffect_plug = 'variant.csfxplug'\neffect_plug_left = 'variant_left.csfxplug'\n\
         [[row]]\nid = 12\neffect_plug = 'variant.csfxplug'\n\
         [[row]]\nid = 13\neffect_plug_left = 'ignored_left.csfxplug'\n\
         [[row]]\nid = 14\nattack = 1",
    );
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Client).unwrap();
    let left = |id| catalog.resolve(id).unwrap().get("effect_plug_left");
    assert_eq!(left(10), Some(ItemValue::Asset("base_left.csfxplug")));
    assert_eq!(left(11), Some(ItemValue::Asset("variant_left.csfxplug")));
    assert_eq!(
        left(12),
        Some(ItemValue::Null),
        "the variant's plug is taken without a left-hand one"
    );
    assert_eq!(left(13), Some(ItemValue::Asset("base_left.csfxplug")));
    assert_eq!(left(14), Some(ItemValue::Asset("base_left.csfxplug")));
    assert_eq!(left(20), Some(ItemValue::Null));
}

#[test]
fn itm_084_template_equipment_puts_hand_items_in_the_hand_role_slots() {
    use crate::entities::looks::template_equipment;

    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = ItemProfile::from_profile(Profile::defaults(&schema, &tables), &tables).unwrap();
    let defaults = ItemCatalog::open(defaults, &MemorySource::new(), ItemAudience::Client).unwrap();
    assert_eq!(
        template_equipment(&defaults, Some(10), Some(20)),
        [(0, 10), (1, 20)]
    );
    assert_eq!(template_equipment(&defaults, None, Some(20)), [(1, 20)]);
    assert!(template_equipment(&defaults, None, None).is_empty());

    let mut assets = profile_source("", &[]);
    let profile = load_profile(&assets);
    add_table(
        &mut assets,
        &profile,
        EQUIPMENT_SLOTS,
        "[[row]]\nid = 2\nkey = 'torso'\n[[row]]\nid = 5\nkey = 'main'\nrole = 'right_hand'\n\
         [[row]]\nid = 6\nkey = 'off'\nrole = 'left_hand'",
    );
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    assert_eq!(
        template_equipment(&catalog, Some(10), Some(20)),
        [(5, 10), (6, 20)]
    );
    assert_eq!(template_equipment(&catalog, Some(10), None), [(5, 10)]);
}

// ITM-042: `items.requirements` names at most 16 numeric `items` columns; another column fails the load,
// naming the file and key.
#[test]
fn itm_042_requirements_name_at_most_16_numeric_columns() {
    let load = |options: &str| {
        ItemProfile::load(
            &profile_source(options, &[]),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
    };
    let profile = load("[requirements]\nstr = 'level_min'\nmight = 'attack'").unwrap();
    assert_eq!(
        profile.requirements().get("str").map(String::as_str),
        Some("level_min")
    );
    let error = load("[requirements]\nstr = 'name'").unwrap_err().to_string();
    assert!(
        error.contains("profile/items.toml: key `requirements.str`"),
        "{error}"
    );
    let mut many = String::from("[requirements]\n");
    for stat in 0..17 {
        writeln!(many, "stat{stat} = 'attack'").unwrap();
    }
    let error = load(&many).unwrap_err().to_string();
    assert!(
        error.contains("profile/items.toml: key `requirements`"),
        "{error}"
    );
}

// ITM-101: list limits of `items`, `equipment_slots` and `item_looks`, 32 equipment slots and 16 part slots.
#[test]
fn itm_101_list_slot_and_part_slot_limits() {
    let assets = profile_source("", &[]);
    let profile = load_profile(&assets);
    let compiles = |name: &str, data: &str| {
        source::compile_format(
            profile.profile().tables().schema(name).unwrap(),
            &format!("tables/{name}.toml"),
            data.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &source::SourceOptions {
                table_name: Some(name.to_owned()),
                ..Default::default()
            },
        )
        .is_ok()
    };
    let list = |count: u32| {
        let values = (0..count).map(|value| value.to_string()).collect::<Vec<_>>();
        format!("[{}]", values.join(", "))
    };
    let names = |count: u32| {
        let values = (0..count).map(|value| format!("'s{value}'")).collect::<Vec<_>>();
        format!("[{}]", values.join(", "))
    };
    let item =
        |column: &str, count| format!("[[row]]\nid = 1\nname = 'item.test'\n{column} = {}", list(count));
    for (column, max) in [("slots", 8), ("blocks", 8), ("races", 32), ("classes", 64)] {
        assert!(compiles(ITEMS, &item(column, max)), "{column}");
        assert!(!compiles(ITEMS, &item(column, max + 1)), "{column}");
    }
    let slot = |id: u32, covers| format!("[[row]]\nid = {id}\nkey = 'slot'\ncovers = {}", list(covers));
    assert!(compiles(EQUIPMENT_SLOTS, &slot(31, 8)));
    assert!(!compiles(EQUIPMENT_SLOTS, &slot(32, 0)));
    assert!(!compiles(EQUIPMENT_SLOTS, &slot(0, 9)));
    // ITM-030 (Q-2609): at most 8 companions, each offset 1 to 100,000.
    let companions = |entries: &[u32]| {
        let entries = entries
            .iter()
            .enumerate()
            .map(|(index, offset)| format!("{{ part_slot = 'p{index}', offset = {offset} }}"))
            .collect::<Vec<_>>();
        format!(
            "[[row]]\nid = 0\nkey = 'outer'\nrole = 'costume'\ncompanions = [{}]",
            entries.join(", ")
        )
    };
    assert!(compiles(
        EQUIPMENT_SLOTS,
        &companions(&[1, 100_000, 3, 4, 5, 6, 7, 8])
    ));
    assert!(!compiles(EQUIPMENT_SLOTS, &companions(&[1; 9])));
    assert!(!compiles(EQUIPMENT_SLOTS, &companions(&[0])));
    assert!(!compiles(EQUIPMENT_SLOTS, &companions(&[100_001])));
    let look = |hides| format!("[[row]]\nid = 1\nmodel = 1\nhides = {}", names(hides));
    assert!(compiles(ITEM_LOOKS, &look(8)));
    assert!(!compiles(ITEM_LOOKS, &look(9)));

    let looks = |count| {
        let mut source = profile_source("", &[]);
        source.insert(
            "profile/profile.toml",
            "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['items', 'looks']",
        );
        source.insert("profile/looks.toml", format!("part_slots = {}", names(count)));
        ItemProfile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
    };
    assert_eq!(
        looks(16)
            .unwrap()
            .profile()
            .list(cs_profile::engine::looks::PART_SLOTS)
            .map(<[_]>::len),
        Some(16)
    );
    let error = looks(17).unwrap_err().to_string();
    assert!(error.contains("part_slots"), "{error}");
}
