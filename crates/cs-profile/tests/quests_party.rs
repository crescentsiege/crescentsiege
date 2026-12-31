//! Q-981 and NQS-150 file placement and defaults.

#![allow(clippy::unwrap_used)]

use cs_profile::{LoadError, MANIFEST_ID, MemorySource, Origin, Profile, ProfileValue, engine};

const SHARED: &str = "profile/quests_party.toml";
const WORLD: &str = "profile/world/quests_party.toml";
const SHARED_VALUES: &str = "
[board]
class_lines=[[1,2],[3]]
level_bands=[[1,4],[5,8]]
message_max=32
page_size=7
scope='world'
[party]
max_size=5
members_invite=true
[quests]
label_accept='test.accept'
label_complete='test.complete'
label_decline='test.decline'
label_npc_accept='test.npc_accept'
label_npc_decline='test.npc_decline'
reset_hour=6
reset_weekday=3
";
const SHARED_KEYS: &[&str] = &[
    "board.class_lines",
    "board.level_bands",
    "board.message_max",
    "board.page_size",
    "board.scope",
    "party.max_size",
    "party.members_invite",
    "quests.label_accept",
    "quests.label_complete",
    "quests.label_decline",
    "quests.label_npc_accept",
    "quests.label_npc_decline",
    "quests.reset_hour",
    "quests.reset_weekday",
];
const SERVER: &str = "[board]\nmax_entries=32\n[quests]\nmax_active=25\n[party]\nsame_zone=true";
const MANIFEST: &str = "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party']";

fn load(files: &[(&str, &str)]) -> Result<Profile, LoadError> {
    let mut source = MemorySource::new().with(MANIFEST_ID, MANIFEST);
    for &(file, contents) in files {
        source.insert(file, contents);
    }
    Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

fn assert_shared_values(profile: &Profile) {
    let list = |values: &[i64]| ProfileValue::List(values.iter().copied().map(ProfileValue::Int).collect());
    assert_eq!(
        profile.list("board.class_lines"),
        Some(&[list(&[1, 2]), list(&[3])][..])
    );
    assert_eq!(
        profile.list("board.level_bands"),
        Some(&[list(&[1, 4]), list(&[5, 8])][..])
    );
    assert_eq!(profile.int("board.page_size"), Some(7));
    assert_eq!(profile.int("board.message_max"), Some(32));
    assert_eq!(profile.str("board.scope"), Some("world"));
    assert_eq!(profile.int("party.max_size"), Some(5));
    assert_eq!(profile.bool("party.members_invite"), Some(true));
    assert_eq!(profile.int("quests.reset_hour"), Some(6));
    assert_eq!(profile.int("quests.reset_weekday"), Some(3));
    for (key, value) in [
        ("quests.label_accept", "test.accept"),
        ("quests.label_complete", "test.complete"),
        ("quests.label_decline", "test.decline"),
        ("quests.label_npc_accept", "test.npc_accept"),
        ("quests.label_npc_decline", "test.npc_decline"),
    ] {
        assert_eq!(profile.str(key), Some(value), "{key}");
    }
    for &key in SHARED_KEYS {
        assert_eq!(profile.origin(key), Some(&Origin::File(SHARED.into())), "{key}");
    }
}

fn assert_server_values(profile: &Profile) {
    assert_eq!(profile.bool("party.same_zone"), Some(true));
    for (key, value) in [("board.max_entries", 32), ("quests.max_active", 25)] {
        assert_eq!(profile.int(key), Some(value), "{key}");
    }
    for key in ["board.max_entries", "quests.max_active", "party.same_zone"] {
        assert_eq!(profile.origin(key), Some(&Origin::File(WORLD.into())), "{key}");
    }
}

#[test]
fn client_view_loads_shared_quests_party_keys_with_world_defaults() {
    let profile = load(&[(SHARED, SHARED_VALUES)]).unwrap();
    assert_shared_values(&profile);
    assert_eq!(profile.origin("board.max_entries"), Some(&Origin::Default));
    assert_eq!(profile.int("board.max_entries"), Some(4096));
}

#[test]
fn world_only_loads_with_shared_quests_party_defaults() {
    let profile = load(&[(WORLD, SERVER)]).unwrap();
    assert_server_values(&profile);
    for &key in SHARED_KEYS {
        assert_eq!(profile.origin(key), Some(&Origin::Default), "{key}");
    }
    assert_eq!(profile.list("board.class_lines"), Some(&[][..]));
    assert_eq!(profile.list("board.level_bands"), Some(&[][..]));
    assert_eq!(profile.int("board.page_size"), Some(12));
}

#[test]
fn both_quests_party_files_supply_their_keys() {
    let profile = load(&[(SHARED, SHARED_VALUES), (WORLD, SERVER)]).unwrap();
    assert_shared_values(&profile);
    assert_server_values(&profile);
}

#[test]
fn declared_quests_party_group_can_use_all_defaults() {
    let profile = load(&[]).unwrap();
    for key in ["party.max_size", "board.page_size"] {
        assert_eq!(profile.origin(key), Some(&Origin::Default), "{key}");
    }
}

#[test]
fn misplaced_quests_party_keys_name_the_file_and_key() {
    for (file, contents, expected_file, keys) in [
        (WORLD, SHARED_VALUES, SHARED, SHARED_KEYS),
        (
            SHARED,
            SERVER,
            WORLD,
            &["board.max_entries", "quests.max_active", "party.same_zone"][..],
        ),
    ] {
        let error = load(&[(file, contents)]).unwrap_err();
        assert_eq!(error.problems.len(), keys.len(), "{error}");
        for &key in keys {
            assert!(
                error.problems.iter().any(|problem| {
                    problem.file == file
                        && problem.key.as_deref() == Some(key)
                        && problem.kind.to_string().contains(expected_file)
                }),
                "{error}"
            );
        }
    }
}

/// NQS-048 (Q-1946): `quests.label_npc_accept` and `quests.label_npc_decline` are nullable string IDs, unset by
/// default; an empty value is unset and a value that is not a string ID is refused.
#[test]
fn q1946_npc_offer_labels_are_nullable_string_ids() {
    let keys = ["quests.label_npc_accept", "quests.label_npc_decline"];
    let profile = load(&[]).unwrap();
    for key in keys {
        assert_eq!(profile.get(key), Some(&ProfileValue::Unset), "{key}");
        assert_eq!(profile.origin(key), Some(&Origin::Default), "{key}");
    }
    let profile = load(&[(SHARED, "[quests]\nlabel_npc_accept=''\nlabel_npc_decline=''")]).unwrap();
    for key in keys {
        assert_eq!(profile.str(key), None, "{key}");
    }
    let error = load(&[(
        SHARED,
        "[quests]\nlabel_npc_accept='Not An Id'\nlabel_npc_decline=3",
    )])
    .unwrap_err();
    for key in keys {
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.key.as_deref() == Some(key)),
            "{key}: {error}"
        );
    }
}

#[test]
fn nqs_061_q_1441_reserve_invites_is_a_world_switch_defaulting_true() {
    let profile = load(&[]).unwrap();
    assert_eq!(profile.bool("party.reserve_invites"), Some(true));
    let profile = load(&[(WORLD, "[party]\nreserve_invites=false")]).unwrap();
    assert_eq!(profile.bool("party.reserve_invites"), Some(false));
    assert_eq!(
        profile.origin("party.reserve_invites"),
        Some(&Origin::File(WORLD.into()))
    );
    let error = load(&[(SHARED, "[party]\nreserve_invites=false")]).unwrap_err();
    assert!(
        error
            .problems
            .iter()
            .any(|problem| problem.key.as_deref() == Some("party.reserve_invites")
                && problem.kind.to_string().contains(WORLD)),
        "{error}"
    );
}

#[test]
fn map_547_validates_full_numbers_in_needs_and_rewards() {
    use cs_formats::table::{NoResolver, compile_with_schema};

    let tables = engine::engine_tables().unwrap();
    let schema = engine::profile_schema().unwrap();
    let manifest = "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['items']";
    let compile = |name, file, input: &str| {
        compile_with_schema(
            tables.get(name).unwrap(),
            file,
            input.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
        .unwrap()
        .bytes
    };
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest)
        .with("tables/items.cstbl", compile("items", "items.csv", "id,name,variant_set\n20,test.tool,3\n"))
        .with(
            "tables/quest_steps.cstbl",
            compile(
                "quest_steps",
                "quest_steps.toml",
                "[[row]]\nquest=1\nstep=1\nvariant=0\nneeds=[{kind='item',item=21,count=1}]\nrewards=[{kind='item',item=22,count=1}]",
            ),
        );
    let variants = compile("item_variants", "item_variants.csv", "id\n31\n");
    let check = |policy, include_variants| {
        let mut source = source.clone().with(
            "profile/items.toml",
            format!("variant_divisor=10\nmissing_variant='{policy}'"),
        );
        if include_variants {
            source.insert("tables/item_variants.cstbl", variants.clone());
        }
        Profile::load(&source, &schema, &tables)
    };
    let error = check("unknown", true).err().unwrap().to_string();
    assert!(
        error.contains("rewards[0].item: unknown item number 22"),
        "{error}"
    );
    let error = check("unknown", false).err().unwrap().to_string();
    assert!(error.contains("needs[0].item: unknown item number 21"), "{error}");
    check("base", true).unwrap();

    // ITM-002A (Q-2198): needs, rewards and kills[].item take a variant number that resolves, and refuse one that
    // does not; no `items` row has the key 21.
    let kills = |item: u32| {
        source
            .clone()
            .with(
                "profile/items.toml",
                "variant_divisor=10\nmissing_variant='unknown'",
            )
            .with("tables/item_variants.cstbl", variants.clone())
            .with(
                "tables/quest_steps.cstbl",
                compile(
                    "quest_steps",
                    "quest_steps.toml",
                    &format!(
                        "[[row]]\nquest=1\nstep=1\nvariant=0\nneeds=[{{kind='item',item=21,count=1}}]\n\
                         kills=[{{templates=[],count=1,item={item}}}]\n\
                         rewards=[{{kind='item',item=21,count=1}}]"
                    ),
                ),
            )
    };
    Profile::load(&kills(21), &schema, &tables).unwrap();
    let error = Profile::load(&kills(23), &schema, &tables)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("kills[0].item: unknown item number 23"), "{error}");

    // A source without compiled `items` can't resolve item numbers, so the check is skipped and the load succeeds.
    let without_items = MemorySource::new()
        .with(MANIFEST_ID, manifest)
        .with(
            "profile/items.toml",
            "variant_divisor=10\nmissing_variant='unknown'",
        )
        .with(
            "tables/quest_steps.cstbl",
            compile(
                "quest_steps",
                "quest_steps.toml",
                "[[row]]\nquest=1\nstep=1\nvariant=0\nneeds=[{kind='item',item=21,count=1}]",
            ),
        );
    Profile::load(&without_items, &schema, &tables).unwrap();
}

#[test]
fn nqs_005_q2200_q2201_giver_entries_take_an_optional_list_order_and_text() {
    use cs_formats::table::{NoResolver, compile_with_schema};

    let tables = engine::engine_tables().unwrap();
    let compile = |input: &str| {
        compile_with_schema(
            tables.get("quests").unwrap(),
            "quests.toml",
            input.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
    };
    // An entry may carry its own list_order and greeting text; without them they are null, and the quest's own
    // list_order and the template's quest_text apply (NQS-005, Q-2200, Q-2201).
    compile(
        "[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,classes=[1],list_order=10275,text='test.talk'},{template=7,classes=[2]}]",
    )
    .unwrap();
    let error = compile("[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,text=5}]")
        .err()
        .unwrap();
    let error = format!("{error:?}");
    assert!(error.contains("text"), "{error}");
    let error = compile("[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,list_order=-1}]")
        .err()
        .unwrap();
    let error = format!("{error:?}");
    assert!(error.contains("list_order"), "{error}");
    let error = compile("[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,list_order=4294967296}]")
        .err()
        .unwrap();
    let error = format!("{error:?}");
    assert!(error.contains("list_order"), "{error}");
}

/// NQP-048, NQS-040 (Q-2617, Q-2618): a giver entry may carry its own `guide_order`, `title`, `summary`, `description`
/// and `location`, as the complete profile's `quests` rows do; an entry without them holds nulls, so a source written
/// before them compiles unchanged. Each field takes only its own type, and an error names the field.
#[test]
fn nqp_048_q2617_q2618_giver_entries_take_an_optional_guide_order_text_and_location() {
    use cs_formats::table::{NoResolver, Value, compile_with_schema};

    let tables = engine::engine_tables().unwrap();
    let compile = |input: &str| {
        compile_with_schema(
            tables.get("quests").unwrap(),
            "quests.toml",
            input.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
    };
    let profile = Profile::defaults(&engine::profile_schema().unwrap(), &tables);
    // Each giver entry of quest 1 as its fields' names and values, in their debug form.
    let entries = |input: &str| -> Vec<Vec<(String, String)>> {
        let compiled = compile(input).unwrap();
        let table = profile.tables().open("quests", &compiled.bytes).unwrap();
        let row = table.get(1u32).unwrap();
        match row.get("giver") {
            Some(Value::List(givers)) => givers
                .iter()
                .map(|entry| {
                    entry
                        .record_fields()
                        .into_iter()
                        .flatten()
                        .map(|(name, value)| (name.to_owned(), format!("{value:?}")))
                        .collect()
                })
                .collect(),
            _ => Vec::new(),
        }
    };
    let value = |entry: Option<&Vec<(String, String)>>, name: &str| {
        entry
            .into_iter()
            .flatten()
            .find_map(|(key, found)| (key == name).then(|| found.clone()))
    };
    let fields = ["guide_order", "title", "summary", "description", "location"];
    let fixture = entries(include_str!("fixtures/complete-profile/tables/quests.toml"));
    assert_eq!(fixture.len(), 2);
    let expected = [
        format!("{:?}", Value::UInt(0)),
        format!("{:?}", Value::Text("fixture.quest_first")),
        format!("{:?}", Value::Text("fixture.quest_first_summary")),
        format!("{:?}", Value::Text("fixture.quest_first_text")),
        format!("{:?}", Value::UInt(1)),
    ];
    for (name, expected) in fields.iter().zip(&expected) {
        assert_eq!(value(fixture.first(), name).as_ref(), Some(expected), "{name}");
    }
    let null = format!("{:?}", Value::Null);
    assert_eq!(
        value(fixture.get(1), "guide_order"),
        Some(format!("{:?}", Value::UInt(1)))
    );
    for name in fields.iter().skip(1) {
        assert_eq!(value(fixture.get(1), name).as_ref(), Some(&null), "{name}");
    }
    // A source without the fields compiles; every one is null.
    let before = entries("[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,list_order=3}]");
    for name in fields {
        assert_eq!(value(before.first(), name).as_ref(), Some(&null), "{name}");
    }
    for (entry, name) in [
        ("guide_order=-1", "guide_order"),
        ("guide_order=4294967296", "guide_order"),
        ("title=5", "title"),
        ("summary=5", "summary"),
        ("description=5", "description"),
        ("location='place'", "location"),
    ] {
        let error = compile(&format!(
            "[[row]]\nid=1\ntitle='test.title'\ngiver=[{{template=7,{entry}}}]"
        ))
        .err();
        assert!(error.is_some(), "{entry} is refused");
        let error = format!("{error:?}");
        assert!(error.contains(name), "{entry}: {error}");
    }
}

/// NQS-040, NQS-051, NQP-048 (Q-2620): a giver entry may carry its own `portrait` and a quest its own `guide_order`,
/// as the complete profile's `quests` row does (portrait 3 on the first entry, guide order 2 on the quest); an entry
/// or a quest without them holds null, so a source written before them compiles unchanged. Each takes only a u32, and
/// an error names the field.
#[test]
fn nqs_040_q2620_giver_entries_take_an_optional_portrait_and_quests_a_guide_order() {
    use cs_formats::table::{NoResolver, Value, compile_with_schema};

    let tables = engine::engine_tables().unwrap();
    let compile = |input: &str| {
        compile_with_schema(
            tables.get("quests").unwrap(),
            "quests.toml",
            input.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
    };
    let profile = Profile::defaults(&engine::profile_schema().unwrap(), &tables);
    // Quest 1's `guide_order` and each of its giver entries' `portrait`, in their debug form.
    let read = |input: &str| -> (String, Vec<String>) {
        let compiled = compile(input).unwrap();
        let table = profile.tables().open("quests", &compiled.bytes).unwrap();
        let row = table.get(1u32).unwrap();
        let order = format!("{:?}", row.get("guide_order"));
        let portraits = match row.get("giver") {
            Some(Value::List(givers)) => givers
                .iter()
                .map(|entry| {
                    let portrait = entry
                        .record_fields()
                        .into_iter()
                        .flatten()
                        .find_map(|(name, value)| (name == "portrait").then_some(value));
                    format!("{portrait:?}")
                })
                .collect(),
            _ => Vec::new(),
        };
        (order, portraits)
    };
    let some = |value: Value<'static>| format!("{:?}", Some(value));
    let (order, portraits) = read(include_str!("fixtures/complete-profile/tables/quests.toml"));
    assert_eq!(order, some(Value::UInt(2)));
    assert_eq!(portraits, [some(Value::UInt(3)), some(Value::Null)]);
    // A source without the fields compiles; both are null.
    let (order, portraits) = read("[[row]]\nid=1\ntitle='test.title'\ngiver=[{template=7,list_order=3}]");
    assert_eq!(order, some(Value::Null));
    assert_eq!(portraits, [some(Value::Null)]);
    let (order, portraits) =
        read("[[row]]\nid=1\ntitle='test.title'\nguide_order=0\ngiver=[{template=7,portrait=4294967295}]");
    assert_eq!(order, some(Value::UInt(0)));
    assert_eq!(portraits, [some(Value::UInt(4_294_967_295))]);
    for (row, name) in [
        ("giver=[{template=7,portrait=-1}]", "portrait"),
        ("giver=[{template=7,portrait=4294967296}]", "portrait"),
        ("giver=[{template=7,portrait='face'}]", "portrait"),
        ("guide_order=-1", "guide_order"),
        ("guide_order=4294967296", "guide_order"),
        ("guide_order='first'", "guide_order"),
    ] {
        let error = compile(&format!("[[row]]\nid=1\ntitle='test.title'\n{row}")).err();
        assert!(error.is_some(), "{row} is refused");
        let error = format!("{error:?}");
        assert!(error.contains(name), "{row}: {error}");
    }
}
