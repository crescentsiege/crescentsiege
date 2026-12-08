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
    "quests.reset_hour",
    "quests.reset_weekday",
];
const SERVER: &str = "[board]\nmax_entries=32\n[quests]\nmax_active=25\n[party]\nsame_zone=true";
const MANIFEST: &str = "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['quests_party']";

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
    let manifest = "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['items']";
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
