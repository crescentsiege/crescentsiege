use std::sync::Arc;

use cs_formats::table::{
    KeyRef, Lookup, NoResolver, RowInput, Schema, SourceFormat, Table, TableBuilder, source,
};
use cs_profile::MemorySource;
use cs_profile::engine::{
    engine_tables,
    item_server::{DROP_ENTRIES, PRODUCTION, SERVICE_RECIPES},
    npcs::validate_table,
    profile_schema,
};
use cs_storage::{AccountId, CharId, Character, CharacterState};
use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile};

use super::*;

#[test]
fn isv_151_drop_entry_indices_allow_256_entries_per_table() {
    let schemas = engine_tables().unwrap();
    let mut builder = TableBuilder::new(schemas.get(DROP_ENTRIES).unwrap());
    let row = |table, index| {
        RowInput::new(())
            .with("table", table)
            .with("index", index)
            .with("kind", "item")
            .with("value", 1u32)
            .with("chance", 1u32)
    };
    for index in 0..256u32 {
        assert!(builder.push_row(row(1u32, index)));
    }
    assert!(builder.push_row(row(2u32, 0u32)));
    assert!(!builder.push_row(row(1u32, 256u32)));
    assert_eq!(builder.row_count(), 257);
    assert_eq!(builder.errors()[0].column.as_deref(), Some("index"));
}

// Project the engine schema onto the key columns used by the row-count checks.
fn limit_table(name: &str, keys: [&str; 2], values: impl IntoIterator<Item = [u32; 2]>) -> Table {
    let schemas = engine_tables().unwrap();
    let schema = schemas.get(name).unwrap();
    let projected = Schema::with_constraints(
        keys.iter()
            .map(|key| schema.column(key).unwrap().clone())
            .collect(),
        Some(keys.iter().map(|key| (*key).to_owned()).collect()),
        Vec::new(),
        Vec::new(),
    )
    .unwrap();
    let mut builder = TableBuilder::new(&projected);
    for [first, second] in values {
        assert!(builder.push_row(RowInput::new(()).with(keys[0], first).with(keys[1], second)));
    }
    let compiled = builder.finish(&|_: &str, _: KeyRef<'_>| Lookup::Found).unwrap();
    Table::from_bytes(compiled.bytes()).unwrap()
}

#[test]
fn isv_151_service_recipe_limit_applies_per_service() {
    for count in [65_536, 65_537] {
        let table = limit_table(
            SERVICE_RECIPES,
            ["service", "id"],
            (0..count).map(|id| [1, id]).chain([[2, 0]]),
        );
        let outcome = validate_table("service_recipes", SERVICE_RECIPES, &table, |_, _| Some(true));
        if count == 65_536 {
            outcome.unwrap();
        } else {
            assert!(outcome.unwrap_err().contains("service exceeds 65,536 recipes"));
        }
    }
}

#[test]
fn isv_151_production_limit_applies_to_the_whole_table() {
    for count in [1_000_000, 1_000_001] {
        let table = limit_table(
            PRODUCTION,
            ["code", "index"],
            (0..count).map(|row| [row / 65_536, row % 65_536]),
        );
        let outcome = validate_table("production", PRODUCTION, &table, |_, _| Some(true));
        if count == 1_000_000 {
            outcome.unwrap();
        } else {
            assert!(outcome.unwrap_err().contains("production exceeds 1,000,000 rows"));
        }
    }
}

const AREAS: &str = r#"
[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'pouch'
kind = 'extra'
size = 3
enabled_by = { area = 0, index = 0 }
[[row]]
id = 3
key = 'bag'
kind = 'bag'
size = 3
place_accept = ['true', 'false']
[[row]]
id = 4
key = 'storage'
kind = 'storage'
size = 24
pages = 2
[[row]]
id = 5
key = 'familiar'
kind = 'companion'
size = 7
"#;

const ITEMS: &str = r#"
[[row]]
id = 101
name = 'item.pouch'
slots = [0]
capacity = 2
weight = 10
durability_max = 60
lifetime = 5
[[row]]
id = 102
name = 'item.stone'
stack_max = 4
weight = 3
"#;

fn model(areas: &str) -> Result<InventoryProfile, String> {
    let mut assets = MemorySource::new().with(
        "profile/profile.toml",
        "name = 'inventory-test'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
    );
    let profile = ItemProfile::load(&assets, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    for (name, text) in [("items", ITEMS), ("inventory_areas", areas)] {
        let schema = profile.profile().tables().schema(name).unwrap();
        let compiled = source::compile_format(
            schema,
            name,
            text.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &source::SourceOptions {
                table_name: Some(name.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assets.insert(cs_profile::compiled_table_id(name), compiled.bytes);
    }
    let areas = profile
        .profile()
        .tables()
        .open_from(&assets, "inventory_areas")
        .unwrap();
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    InventoryProfile::load(
        catalog,
        &BTreeMap::from([("inventory_areas".into(), Arc::new(areas))]),
    )
}

fn character() -> Character {
    Character {
        id: CharId(1),
        account_id: Some(AccountId(1)),
        world: 0,
        slot: Some(0),
        name: "Aster".to_owned(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![],
        state: CharacterState::default(),
        deleted_at: None,
        created_at: 0,
        last_saved_at: 0,
        storage_serial_conflicts: vec![],
        blocked_characters: vec![],
    }
}

#[test]
fn bag_free_rule_counts_empty_enabled_bag_places() {
    use crate::zone::rules::CharacterRuleInput;
    use cs_script::{HostOptions, ScriptHost, Value, profile::engine_signatures};

    let model = model(AREAS).unwrap();
    let mut character = character();
    character.state.zone = 1;
    let chunk = r#"
return {
    derive_stats = function(character)
        return { hp_max = 100 + (character.bag_free or 0), mp_max = 50,
                 attack_interval = 1.5, attack_reach = 2, values = {} }
    end,
}
"#;
    let mut host = ScriptHost::load(
        &[("profile/rules/items.luau", chunk)],
        engine_signatures().unwrap(),
        HostOptions::default(),
    )
    .unwrap();
    let view = |character: &Character, profile: Option<&InventoryProfile>| {
        CharacterRuleInput::live(character, &BTreeMap::new(), None, 0, BTreeMap::new(), profile)
            .for_derivation()
            .into_value()
    };
    assert_eq!(view(&character, None).field("bag_free"), Some(Value::Nil));
    let empty = view(&character, Some(&model));
    assert_eq!(empty.field("bag_free"), Some(Value::Int(3)));
    assert_eq!(
        host.call("derive_stats", &[empty]).unwrap().field("hp_max"),
        Some(Value::Int(103)),
    );

    let pouch = initial_item(model.catalog.resolve(101).unwrap(), 0);
    let stone = initial_item(model.catalog.resolve(102).unwrap(), 0);
    character.state.inventory = into_slots(Places::from([
        (ItemPlace { area: 0, index: 0 }, pouch),
        (ItemPlace { area: 1, index: 0 }, stone.clone()),
        (ItemPlace { area: 3, index: 0 }, stone.clone()),
        (ItemPlace { area: 3, index: 1 }, stone.clone()),
        (ItemPlace { area: 4, index: 0 }, stone),
    ]))
    .into();
    let occupied = view(&character, Some(&model));
    assert_eq!(occupied.field("bag_free"), Some(Value::Int(2)));
    assert_eq!(
        host.call("derive_stats", &[occupied]).unwrap().field("hp_max"),
        Some(Value::Int(102)),
    );
}

#[test]
fn t_isv_01_area_kinds_and_free_place_order() {
    let model = model(AREAS).unwrap();
    let character = character();
    let player = ItemPlayer {
        familiar: None,
        character: &character,
        rule_view: cs_script::Value::Nil,
        rules: None,
    };
    let mut pouch = initial_item(model.catalog.resolve(101).unwrap(), 20);
    assert_eq!((pouch.durability, pouch.expires), (60, Some(320)));
    pouch.serial = 1;
    let worn = ItemPlace { area: 0, index: 0 };
    let bag = ItemPlace { area: 3, index: 0 };
    let spare_bag = ItemPlace { area: 3, index: 2 };
    let extra = ItemPlace { area: 1, index: 0 };
    let mut places = Places::from([(bag, pouch)]);
    assert_eq!(model.size(1, &places, false), 0);
    assert_eq!(model.size(4, &places, false), 24);
    assert_eq!(model.size(5, &places, false), 0);
    assert_eq!(model.size(5, &places, true), 7);
    places = model
        .move_place(
            &places,
            &MoveRequest {
                from: bag,
                to: worn,
                serial: 1,
                count: 0,
                storage_capacity: None,
            },
            &player,
            || unreachable!(),
        )
        .unwrap();
    assert_eq!(model.size(1, &places, false), 2);
    let stone = initial_item(model.catalog.resolve(102).unwrap(), 0);
    places = model.put(&places, &stone, 3, &player, |_| Ok(vec![2])).unwrap();
    places = model
        .put(&places, &stone, 6, &player, |_| Ok(vec![3, 4]))
        .unwrap();
    assert_eq!(
        (places[&bag].count, places[&spare_bag].count, places[&extra].count),
        (4, 4, 1)
    );
    assert_eq!(places[&bag].serial, 2);
    assert_eq!(
        model.move_place(
            &places,
            &MoveRequest {
                from: worn,
                to: spare_bag,
                serial: 1,
                count: 0,
                storage_capacity: None
            },
            &player,
            || unreachable!()
        ),
        Err(ItemError::NotAllowed)
    );
    assert_eq!(
        model.put(&places, &stone, 8, &player, |_| unreachable!()),
        Err(ItemError::Space)
    );
    assert_eq!(model.weight(&places, false), 37);
    take(&mut places, extra, 4, 1).unwrap();
    take(&mut places, spare_bag, 3, 4).unwrap();
    places = model
        .move_place(
            &places,
            &MoveRequest {
                from: worn,
                to: spare_bag,
                serial: 1,
                count: 0,
                storage_capacity: None,
            },
            &player,
            || unreachable!(),
        )
        .unwrap();
    assert_eq!(model.size(1, &places, false), 0);
    assert!(
        super::tests::model(&AREAS.replace("size = 3", "size = 1024"))
            .unwrap_err()
            .contains("1024 places")
    );
}

#[test]
fn t_isv_04_weight_money_and_inventory_batching() {
    let model = model(AREAS).unwrap();
    assert_eq!(check_weight(10, 10), Ok(()));
    assert_eq!(check_weight(11, 10), Err(ItemError::Heavy));
    assert_eq!(balance(10, -10, 10), Ok(0));
    assert_eq!(balance(10, -11, 10), Err(ItemError::Funds));
    assert_eq!(balance(0, 10, 10), Ok(10));
    assert_eq!(balance(10, 1, 10), Err(ItemError::MoneyLimit));
    assert_eq!(credit_reward(8, 5, 10), (10, 3));
    let slots: Vec<_> = (0..65)
        .map(|index| {
            let mut item = initial_item(model.catalog.resolve(102).unwrap(), 0);
            item.serial = u64::from(index) + 1;
            InventorySlot {
                place: ItemPlace { area: 3, index },
                item,
            }
        })
        .collect();
    let old = model.summary(&[], 0, 100);
    let new = model.summary(&slots, 1, 30);
    let notice = ItemDetail {
        text: "items.test".into(),
        args: Vec::new(),
    };
    let updates = new.updates(
        &old,
        &model,
        &[],
        &slots,
        InventoryReason::Script,
        Some(notice.clone()),
    );
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].changes.len(), 64);
    assert!(updates[0].money.is_none() && updates[0].weight.is_none() && updates[0].notice.is_none());
    assert_eq!(updates[1].changes.len(), 1);
    assert_eq!(updates[1].money, Some(1));
    assert_eq!(updates[1].weight, Some(new.weight));
    assert_eq!(updates[1].notice, Some(notice));
}

/// SKS-110 `carried_counts` counts the places ISV-034 consumes from: a stack at a bag index at or above the
/// area's size, or in an extra area whose enabling place is empty, is neither counted nor taken.
#[test]
fn sks_110_carried_counts_skip_places_that_do_not_exist() {
    let model = model(AREAS).unwrap();
    let mut stone = initial_item(model.catalog.resolve(102).unwrap(), 0);
    let mut at = |count, serial| {
        stone.count = count;
        stone.serial = serial;
        stone.clone()
    };
    let places = Places::from([
        (ItemPlace { area: 3, index: 1 }, at(2, 1)),
        (ItemPlace { area: 3, index: 3 }, at(3, 2)),
        (ItemPlace { area: 1, index: 0 }, at(4, 3)),
    ]);
    let counts = model.carried_counts(&places);
    assert_eq!(
        counts,
        BTreeMap::from([("102".to_owned(), cs_script::Value::Int(2))])
    );
    assert!(model.has(&places, 102, 2));
    assert!(!model.has(&places, 102, 3));
    assert_eq!(
        model.take_number(&places, 102, 3).err(),
        Some(ItemError::Refused(ItemCode::Unavailable))
    );
}
