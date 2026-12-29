//! Registry and validation coverage for the C6 client profile declarations.

#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use cs_formats::table::{KeyRef, Lookup, NoResolver, SourceOptions, Value, compile_with_schema};
use cs_pack_core::Role;
use cs_profile::{
    FolderSource, MANIFEST_ID, MemorySource, Origin, Profile,
    engine::{engine_tables, npcs, profile_schema},
    rules::engine_rule,
};

const TABLES: &[(&str, Role, u16)] = &[
    ("object_motions", Role::Client, 2),
    ("portraits", Role::Client, 1),
    ("helper_messages", Role::Client, 2),
    ("helper_keywords", Role::Client, 1),
    ("board_sections", Role::Both, 1),
    ("help_pages", Role::Client, 1),
    ("world_map_pages", Role::Client, 1),
    ("world_map_finds", Role::Client, 1),
    ("tips", Role::Client, 2),
    ("story_scenes", Role::Client, 2),
    ("timer_kinds", Role::Client, 1),
    ("quest_headings", Role::Client, 1),
    ("quest_locations", Role::Client, 2),
    ("quest_maps", Role::Client, 1),
    ("target_frames", Role::Client, 1),
    ("warp_looks", Role::Client, 1),
];

fn fixture() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/complete-profile"
    ))
}

fn source(name: &str) -> String {
    fs::read_to_string(fixture().join(format!("tables/{name}.toml"))).unwrap()
}

fn compile(name: &str, source: &str) -> Vec<u8> {
    compile_with_schema(
        engine_tables().unwrap().get(name).unwrap(),
        &format!("tables/{name}.toml"),
        source.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes
}

#[test]
fn client_tables_load_fixture_rows_with_declared_roles_and_versions() {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    for &(name, role, version) in TABLES {
        assert_eq!(npcs::table_role(name), Some(role));
        let mut bytes = compile(name, &source(name));
        let table = profile.tables().open(name, &bytes).unwrap();
        assert_eq!(table.len(), 1, "{name}");
        assert_eq!(table.format_version(), version, "{name}");
        bytes.pop();
        assert!(profile.tables().open(name, &bytes).is_err(), "{name}");
    }
}

#[test]
fn portraits_allow_a_missing_first_texture() {
    let bytes = compile(
        "portraits",
        r#"
        [[row]]
        id = 1
        second = "textures/fixture.ktx2"

        [[row]]
        id = 2
        "#,
    );
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let table = profile.tables().open("portraits", &bytes).unwrap();
    let row = table.get(1u32).unwrap();
    assert_eq!(row.get("first"), Some(Value::Null));
    assert_eq!(row.get("second"), Some(Value::Asset("textures/fixture.ktx2")));
    let row = table.get(2u32).unwrap();
    assert_eq!(row.get("first"), Some(Value::Null));
    assert_eq!(row.get("second"), Some(Value::Null));
}

#[test]
fn client_tables_refuse_invalid_rows_and_references() {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    for (name, from, to, column) in [
        ("object_motions", "rate = 1.0", "rate = 0.0", "rate"),
        ("tips", "[1, 5]", "[5, 1]", "levels"),
        ("story_scenes", "end = 2.0", "end = 0.0", "captions"),
        ("world_map_pages", "kind = \"world\"", "kind = \"zone\"", "area"),
    ] {
        let bytes = compile(name, &source(name).replace(from, to));
        let error = profile.tables().open(name, &bytes).unwrap_err();
        assert!(error.to_string().contains(column), "{error}");
    }

    let error = compile_with_schema(
        tables.get("world_map_finds").unwrap(),
        "tables/world_map_finds.toml",
        source("world_map_finds").as_bytes(),
        &|table: &str, key: KeyRef<'_>| {
            assert_eq!((table, key), ("world_map_pages", KeyRef::U32(1)));
            Lookup::Missing
        },
        &SourceOptions::default(),
    )
    .unwrap_err();
    assert_eq!(error[0].column_name.as_deref(), Some("page"));
}

/// Opens an `object_motions` source with the profile tables, as the client does at load, and checks it as a package
/// build does; returns both errors, or `None` when both accept it.
fn open_motions(source: &str) -> Option<(String, String)> {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let bytes = compile("object_motions", source);
    let opened = profile.tables().open("object_motions", &bytes);
    let table = cs_formats::table::Table::from_bytes(&bytes).unwrap();
    let built = npcs::validate_table("tables/object_motions.toml", "object_motions", &table, |_, _| {
        None
    });
    assert_eq!(
        opened.is_ok(),
        built.is_ok(),
        "load and build disagree: {opened:?} / {built:?}"
    );
    Some((opened.err()?.to_string(), built.err()?))
}

const MOTION_ROW: &str = "[[row]]\nkind = 4\nopen = false\ncolour = 0xffffffff\n";

// NQP-013 (Q-1744): a row listing the same part twice is invalid and rejected at load, naming the table, the row key
// and the part's column; the same part in the other state's row, and distinct parts in one row, are fine.
#[test]
fn nqp_013_a_motion_row_listing_a_part_twice_is_rejected_at_load() {
    let valid = format!(
        "{MOTION_ROW}rate = 1.0\nparts = [{{ part = 0, axis = 'x', angle = 1.0 }}, {{ part = 2, axis = 'y', angle = 0.5 }}]\n\
         [[row]]\nkind = 4\nopen = true\nrate = 1.0\ncolour = 0\nparts = [{{ part = 0, axis = 'x', angle = 0.0 }}]"
    );
    assert_eq!(open_motions(&valid), None);
    let twice = format!(
        "{MOTION_ROW}rate = 1.0\nparts = [{{ part = 2, axis = 'x', angle = 1.0 }}, {{ part = 0, axis = 'y', angle = 0.5 }}, \
         {{ part = 2, axis = 'z', angle = -0.5 }}]"
    );
    let (opened, built) = open_motions(&twice).unwrap();
    for error in [opened, built] {
        assert!(error.contains("object_motions"), "{error}");
        assert!(error.contains("parts.2.part"), "{error}");
        assert!(error.contains("more than once"), "{error}");
    }
}

// NQP-013 (Q-1744): a row whose `rate` is zero or negative is invalid and rejected at load, naming the table and the
// rate column; a non-finite rate cannot be written to a table at all (TBL-002).
#[test]
fn nqp_013_a_motion_row_with_a_rate_that_is_not_finite_and_positive_is_rejected_at_load() {
    assert_eq!(open_motions(&format!("{MOTION_ROW}rate = 0.001")), None);
    for rate in ["0.0", "-0.0", "-1.0"] {
        let (opened, built) = open_motions(&format!("{MOTION_ROW}rate = {rate}")).unwrap();
        for error in [opened, built] {
            assert!(error.contains("object_motions"), "{rate}: {error}");
            assert!(error.contains("rate"), "{rate}: {error}");
            assert!(error.contains("finite and positive"), "{rate}: {error}");
        }
    }
    for rate in ["inf", "-inf", "nan"] {
        let result = compile_with_schema(
            engine_tables().unwrap().get("object_motions").unwrap(),
            "tables/object_motions.toml",
            format!("{MOTION_ROW}rate = {rate}").as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        );
        assert!(result.is_err(), "{rate}");
    }
}

#[test]
fn client_table_row_limit_is_checked_when_opening_compiled_bytes() {
    use std::fmt::Write as _;
    let mut source = String::new();
    for id in 0..=4096 {
        writeln!(
            source,
            "[[row]]\nid = {id}\nword = 'match'\nkey = 0\nchance = 100"
        )
        .unwrap();
    }
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let bytes = compile("helper_keywords", &source);
    let error = profile.tables().open("helper_keywords", &bytes).unwrap_err();
    assert!(error.to_string().contains("at most 4096 rows"), "{error}");
}

#[test]
fn client_profile_fixture_supplies_each_declared_key() {
    let mut client = cs_profile::ProfileSchema::new();
    cs_profile::engine::c6_client::register_profile(&mut client).unwrap();
    let profile = Profile::load_with_rule_exports(
        &FolderSource::new(fixture()),
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
        |_, file, _| {
            Ok(vec![
                file.rsplit('/').next().unwrap().trim_end_matches(".luau").into(),
            ])
        },
    )
    .unwrap();
    for entry in client.entries() {
        assert_eq!(
            profile.origin(&entry.name),
            Some(&Origin::File(entry.file())),
            "{}",
            entry.name
        );
    }
}

#[test]
fn shared_rules_have_client_signatures_used_by_client_presentation() {
    for (name, output) in [
        ("party_level_ok", "allowed"),
        ("party_level_band", "low"),
        ("quest_reward_amount", "amount"),
        ("mail_postage", "postage"),
    ] {
        let signature = engine_rule(name).unwrap();
        assert!(signature.client_side, "{name}");
        assert_eq!(signature.outputs[0].name, output, "{name}");
    }
}

#[test]
fn profile_rejects_non_wire_reply_operations_and_overlapping_board_columns() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    for (group, file, contents, expected) in [
        (
            "wkc",
            "profile/wkc.toml",
            "[wkc.codes.TreasuryReply.create.money_limit]\ntext = 'fixture.help_body'",
            "unknown reply operation",
        ),
        (
            "quests_party_ui",
            "profile/ui/quests_party.toml",
            "[nqp.board]\ncolumns = [{content = 'name', first = 0}, {content = 'zone', first = 1}]",
            "column ranges overlap",
        ),
    ] {
        let manifest =
            format!("name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['{group}']");
        let source = MemorySource::new()
            .with(MANIFEST_ID, manifest)
            .with(file, contents);
        let error = Profile::load(&source, &schema, &tables).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn map_vote_views_are_named_and_unique_in_current_profiles() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    for (api, pages, expected) in [
        ("2.4", "{page = 0}", Some("loads only 3.x profiles")),
        ("3.0", "{page = 0}", Some("map-vote page requires a view")),
        ("3.0", "{page = 0, view = 'board'}", Some("view")),
        (
            "3.0",
            "{page = 0, view = 'menu'}, {page = 1, view = 'menu'}",
            Some("duplicate view"),
        ),
        (
            "3.0",
            "{page = 0, view = 'menu'}, {page = 1, view = 'maps'}, {page = 2, view = 'chosen'}, {page = 3, view = 'voted'}, {page = 4, view = 'results'}, {page = 5, view = 'not_authorised'}, {page = 6, view = 'already_voted'}, {page = 7, view = 'vote_over'}",
            None,
        ),
    ] {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                format!("name = 'test'\nversion = '1.0.0'\nprofile_api = '{api}'\n[parts]\nvalues = ['wkc']"),
            )
            .with("profile/wkc.toml", format!("[wkc.map_vote]\npages = [{pages}]"));
        let result = Profile::load(&source, &schema, &tables);
        if let Some(expected) = expected {
            let error = result.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn hud_002_nqp_nation_remaps_validate_bounds_and_paths() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let load = |mapping: &str, complete| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with(
                "profile/ui/quests_party.toml",
                format!("nqp.windows.helper.ids = {mapping}"),
            );
        let source = if complete {
            source
        } else {
            source.with_deferred_references()
        };
        Profile::load(&source, &schema, &tables)
    };
    let defaults = load("{}", true).unwrap();
    let nation = defaults.front_data().creation.nation_ids()[0];
    assert!(
        load(
            &format!("{{portrait={{{nation}='panel/image'}},title='label'}}"),
            true
        )
        .is_ok()
    );
    let external = if nation == 255 { 254 } else { 255 };
    let external_mapping = format!("{{portrait={{{external}='external'}}}}");
    assert!(load(&external_mapping, false).is_ok());
    assert!(
        load(&external_mapping, true)
            .unwrap_err()
            .to_string()
            .contains("unknown nation ID")
    );
    for invalid in [
        "{portrait={0='img'}}".into(),
        "{portrait={256='img'}}".into(),
        "{portrait={1='img',2='img',3='img',4='img',5='img',6='img',7='img',8='img',9='img'}}".into(),
        format!("{{portrait={{{nation}='panel//image'}}}}"),
        format!("{{portrait={{{nation}='image'"),
    ] {
        assert!(load(&invalid, true).is_err(), "{invalid}");
    }
}

/// NQP-020A (Q-2420): `nqp.npc_names` is empty by default, takes up to 32 windows each naming a text control, and
/// refuses an empty or malformed path, a value that is no path, and a 33rd window.
#[test]
fn nqp_020a_q2420_npc_names_default_and_validate() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let load = |body: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with("profile/ui/quests_party.toml", body.to_owned());
        Profile::load(&source, &schema, &tables)
    };
    let defaults = load("").unwrap();
    assert_eq!(
        defaults.get("nqp.npc_names"),
        Some(&cs_profile::ProfileValue::Record([].into()))
    );
    let set =
        load("[nqp]\nnpc_names = { treasury = 'str_npcname', map_vote = 'group_menu/str_npcname' }").unwrap();
    let Some(cs_profile::ProfileValue::Record(names)) = set.get("nqp.npc_names") else {
        panic!("expected a record");
    };
    assert_eq!(
        names.get("map_vote"),
        Some(&cs_profile::ProfileValue::Str("group_menu/str_npcname".into()))
    );
    let full = (0..32)
        .map(|n| format!("w{n} = 'str_npcname'"))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(load(&format!("[nqp]\nnpc_names = {{ {full} }}")).is_ok());
    for invalid in [
        "[nqp]\nnpc_names = { treasury = '' }".to_owned(),
        "[nqp]\nnpc_names = { treasury = 'panel//str_npcname' }".into(),
        "[nqp]\nnpc_names = { treasury = 3 }".into(),
        "[nqp]\nnpc_names = 'treasury'".into(),
        format!("[nqp]\nnpc_names = {{ {full}, w32 = 'str_npcname' }}"),
    ] {
        assert!(load(&invalid).is_err(), "{invalid}");
    }
}

/// NQP-032A (Q-2488): `warp_looks` is a client table keyed by the string ID of a warp's name, with a nullable
/// texture `picture` and nullable `levels` `[low, high]`, at most 1,024 rows; a key that is no string ID is refused.
#[test]
fn nqp_032a_q2488_warp_looks_declare_the_spec_columns() {
    use std::fmt::Write as _;
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    assert_eq!(npcs::table_role("warp_looks"), Some(Role::Client));
    let bytes = compile(
        "warp_looks",
        "[[row]]\nname = 'warp.field'\npicture = 'textures/field.ktx2'\nlevels = [10, 20]\n\
         [[row]]\nname = 'warp.bare'",
    );
    let looks = profile.tables().open("warp_looks", &bytes).unwrap();
    let field = looks.get("warp.field").unwrap();
    assert_eq!(field.get("picture"), Some(Value::Asset("textures/field.ktx2")));
    assert_eq!(
        field.get("levels"),
        Some(Value::List(vec![Value::UInt(10), Value::UInt(20)]))
    );
    let bare = looks.get("warp.bare").unwrap();
    assert_eq!(bare.get("picture"), Some(Value::Null));
    assert_eq!(bare.get("levels"), Some(Value::Null));
    assert!(looks.get("warp.other").is_none());
    let rows = |count: usize| {
        let mut source = String::new();
        for index in 0..count {
            writeln!(source, "[[row]]\nname = 'warp.place_{index}'").unwrap();
        }
        source
    };
    let open = |source: &str| {
        profile
            .tables()
            .open("warp_looks", &compile("warp_looks", source))
            .err()
    };
    assert!(open(&rows(1024)).is_none());
    let error = open(&rows(1025)).unwrap();
    assert!(error.to_string().contains("at most 1024 rows"), "{error}");
    let error = open("[[row]]\nname = 'Field Camp'").unwrap();
    assert!(error.to_string().contains("invalid string ID"), "{error}");
    for invalid in [
        "[[row]]\nname = 'warp.field'\nlevels = [10]",
        "[[row]]\nname = 'warp.field'\nlevels = [10, 70000]",
        "[[row]]\nname = 'warp.field'\npicture = 3",
        "[[row]]\npicture = 'textures/field.ktx2'",
        "[[row]]\nname = 'warp.field'\n[[row]]\nname = 'warp.field'",
    ] {
        let result = compile_with_schema(
            tables.get("warp_looks").unwrap(),
            "tables/warp_looks.toml",
            invalid.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        );
        assert!(result.is_err(), "{invalid}");
    }
}

/// NQP-032A (Q-2488): `nqp.warp.row_colours` is unset by default and takes the three ARGB colours `chosen`, `open`
/// and `too_low`, all of them, and nothing else.
#[test]
fn nqp_032a_q2488_warp_row_colours_default_and_validate() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let load = |body: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with("profile/ui/quests_party.toml", body.to_owned());
        Profile::load(&source, &schema, &tables)
    };
    use cs_profile::ProfileValue as V;
    const KEY: &str = "nqp.warp.row_colours";
    assert_eq!(load("").unwrap().get(KEY), Some(&V::Unset));
    let set =
        load("[nqp.warp]\nrow_colours = { chosen = 0xffedbf72, open = 0xff53cc7e, too_low = 0xffb50008 }");
    let Some(V::Record(colours)) = set.as_ref().unwrap().get(KEY) else {
        panic!("expected a record");
    };
    for (name, colour) in [
        ("chosen", 0xffed_bf72),
        ("open", 0xff53_cc7e),
        ("too_low", 0xffb5_0008),
    ] {
        assert_eq!(colours.get(name), Some(&V::Int(colour)), "{name}");
    }
    for invalid in [
        "[nqp.warp]\nrow_colours = { chosen = 1, open = 2 }",
        "[nqp.warp]\nrow_colours = { chosen = 1, open = 2, too_low = 0x1ffffffff }",
        "[nqp.warp]\nrow_colours = { chosen = 1, open = 2, too_low = -1 }",
        "[nqp.warp]\nrow_colours = { chosen = 1, open = 2, too_low = 3, closed = 4 }",
        "[nqp.warp]\nrow_colours = 3",
    ] {
        assert!(load(invalid).is_err(), "{invalid}");
    }
}

/// NQP-049A (Q-2545): the tracker's `starts_folded` (true), `row_gap` (unset) and `per_page` (0) defaults and
/// ranges; `nqp.tracker.max` takes up to 16 without pages and up to 100 with them.
#[test]
fn nqp_049a_q2545_tracker_keys_default_and_max_depends_on_pages() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let load = |body: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with("profile/ui/quests_party.toml", format!("[nqp.tracker]\n{body}"));
        Profile::load(&source, &schema, &tables)
    };
    use cs_profile::ProfileValue as V;
    let defaults = load("").unwrap();
    assert_eq!(defaults.get("nqp.tracker.starts_folded"), Some(&V::Bool(true)));
    assert_eq!(defaults.get("nqp.tracker.row_gap"), Some(&V::Unset));
    assert_eq!(defaults.int("nqp.tracker.per_page"), Some(0));
    assert_eq!(defaults.int("nqp.tracker.max"), Some(4));
    let set = load("starts_folded = false\nrow_gap = 2\nper_page = 4\nmax = 100").unwrap();
    assert_eq!(set.get("nqp.tracker.starts_folded"), Some(&V::Bool(false)));
    assert_eq!(set.int("nqp.tracker.row_gap"), Some(2));
    assert_eq!(set.int("nqp.tracker.per_page"), Some(4));
    assert_eq!(set.int("nqp.tracker.max"), Some(100));
    for valid in [
        "max = 16",
        "max = 16\nper_page = 0",
        "max = 17\nper_page = 1",
        "row_gap = 0",
        "row_gap = 16",
        "per_page = 16",
    ] {
        assert!(load(valid).is_ok(), "{valid}");
    }
    let error = load("max = 17").unwrap_err().to_string();
    assert!(
        error.contains("nqp.tracker.max") && error.contains("without nqp.tracker.per_page"),
        "{error}"
    );
    assert!(load("max = 17\nper_page = 0").is_err());
    for invalid in [
        "max = 101\nper_page = 4",
        "max = 0\nper_page = 4",
        "per_page = 17",
        "per_page = -1",
        "row_gap = 17",
        "row_gap = -1",
        "starts_folded = 1",
    ] {
        let error = load(invalid).unwrap_err().to_string();
        assert!(error.contains("nqp.tracker."), "{invalid}: {error}");
    }
}

// WKC-003: the client reads the `timer_kinds` (client) and `board_sections` (both roles, at most 8 rows) tables with
// the columns, defaults and bounds the spec defines.
/// HUD-052A (Q-2433): `target_frames` is a client table keyed by `template` with a `frame` u8.
#[test]
fn hud_052a_q2433_target_frames_declare_the_spec_columns() {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    assert_eq!(npcs::table_role("target_frames"), Some(Role::Client));
    let bytes = compile("target_frames", "[[row]]\ntemplate = 7\nframe = 11");
    let frames = profile.tables().open("target_frames", &bytes).unwrap();
    assert_eq!(frames.get(7u32).unwrap().get("frame"), Some(Value::UInt(11)));
    assert!(frames.get(8u32).is_none());
    for invalid in [
        "[[row]]\ntemplate = 7\nframe = 256",
        "[[row]]\ntemplate = 7",
        "[[row]]\nframe = 1",
        "[[row]]\ntemplate = 7\nframe = 1\n[[row]]\ntemplate = 7\nframe = 2",
    ] {
        let result = compile_with_schema(
            tables.get("target_frames").unwrap(),
            "tables/target_frames.toml",
            invalid.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        );
        assert!(result.is_err(), "{invalid}");
    }
}

#[test]
fn wkc_003_timer_kinds_and_board_sections_declare_the_spec_columns() {
    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    assert_eq!(npcs::table_role("timer_kinds"), Some(Role::Client));
    assert_eq!(npcs::table_role("board_sections"), Some(Role::Both));

    let bytes = compile("timer_kinds", "[[row]]\nid = 7\nformat = 'item_count'");
    let timers = profile.tables().open("timer_kinds", &bytes).unwrap();
    let row = timers.get(7u32).unwrap();
    assert!(matches!(
        row.get("format"),
        Some(Value::Enum {
            name: "item_count",
            ..
        })
    ));
    assert!(matches!(row.get("count"), Some(Value::Enum { name: "sum", .. })));
    for column in ["text", "tooltip", "note", "range"] {
        assert_eq!(row.get(column), Some(Value::Null), "{column}");
    }
    for column in ["items", "hide_outside", "exclusive"] {
        assert_eq!(row.get(column), Some(Value::List(vec![])), "{column}");
    }
    assert_eq!(
        row.get("hidden_by"),
        Some(Value::List(vec![Value::Str("world_map")]))
    );
    let bytes = compile("timer_kinds", "[[row]]\nid = 1\nformat = 'value'\nrange = [5, 5]");
    assert!(profile.tables().open("timer_kinds", &bytes).is_err());
    for invalid in [
        "[[row]]\nid = 1\nformat = 'days'",
        "[[row]]\nid = 1\nformat = 'value'\nitems = [1, 2, 3, 4, 5, 6, 7, 8, 9]",
        "[[row]]\nid = 65536\nformat = 'value'",
    ] {
        let result = compile_with_schema(
            tables.get("timer_kinds").unwrap(),
            "tables/timer_kinds.toml",
            invalid.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        );
        assert!(result.is_err(), "{invalid}");
    }

    let bytes = compile(
        "board_sections",
        "[[row]]\nsection = 2\ngroup = 'ranked'\nrows = 16",
    );
    let sections = profile.tables().open("board_sections", &bytes).unwrap();
    let row = sections.get(2u32).unwrap();
    assert_eq!(row.get("prefix"), Some(Value::Str("")));
    assert_eq!(row.get("numbered"), Some(Value::Bool(true)));
    assert_eq!(row.get("value_text"), Some(Value::Null));
    for invalid in [
        "[[row]]\nsection = 1\ngroup = 'g'\nrows = 0",
        "[[row]]\nsection = 1\ngroup = 'g'\nrows = 17",
        "[[row]]\nsection = 256\ngroup = 'g'\nrows = 1",
        "[[row]]\nsection = 1\ngroup = 'g'\nrows = 1\nprefix = 'abcdefghijklmnopqrstuvwxyz0123456'",
    ] {
        let result = compile_with_schema(
            tables.get("board_sections").unwrap(),
            "tables/board_sections.toml",
            invalid.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        );
        assert!(result.is_err(), "{invalid}");
    }
    let nine: String = (0..9)
        .map(|section| format!("[[row]]\nsection = {section}\ngroup = 'g'\nrows = 1\n"))
        .collect();
    let error = profile
        .tables()
        .open("board_sections", &compile("board_sections", &nine))
        .unwrap_err();
    assert!(error.to_string().contains("at most 8 rows"), "{error}");
}

// WKC-130: `profile/wkc.toml` keys take the defaults the spec states and refuse values outside their bounds.
#[test]
fn wkc_130_wkc_keys_default_and_bound_as_specified() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = Profile::defaults(&schema, &tables);
    for (key, value) in [
        ("wkc.timer.slots", 5),
        ("wkc.strip.fold_min", 2),
        ("wkc.report.max_bytes", 30),
        ("wkc.election.name_max", 20),
        ("wkc.election.board_spacing", 6),
        ("wkc.ruler.order_max", 100),
        ("wkc.catapult.y", 80),
        ("wkc.objective_colour", 0xFFFF_FFFF),
        ("wkc.counts_colour", 0xFFFF_FFFF),
        ("wkc.cloak.select_colour", 0xFF00_FF00),
    ] {
        assert_eq!(defaults.int(key), Some(value), "{key}");
    }
    for (key, value) in [
        ("wkc.wait_timeout", 10.0),
        ("wkc.cloak.turn_step", 10.0),
        ("wkc.cloak.turn_start", -20.0),
        ("wkc.cloak.flip", 0.0),
    ] {
        assert_eq!(defaults.float(key), Some(value), "{key}");
    }
    for (key, value) in [
        ("wkc.number.group", ","),
        ("wkc.timer.anchor", "hp_bar/img_mail_normal"),
        ("wkc.objective_route", "chat"),
        ("wkc.cloak.mode", "rows"),
        // WKC-081A (Q-2421)
        ("wkc.report.votes", "rows"),
    ] {
        assert_eq!(defaults.str(key), Some(value), "{key}");
    }
    // WKC-081A (Q-2519): no votes text unless the profile names one.
    assert_eq!(
        defaults.get("wkc.report.votes_text"),
        Some(&cs_profile::ProfileValue::Unset)
    );
    // WKC-080 (Q-2533): no reported box text unless the profile names one.
    assert_eq!(
        defaults.get("wkc.report.reported"),
        Some(&cs_profile::ProfileValue::Unset)
    );
    // WKC-081 (Q-2555): no page texts unless the profile names them.
    for key in ["wkc.report.page_text", "wkc.report.pages_text"] {
        assert_eq!(defaults.get(key), Some(&cs_profile::ProfileValue::Unset), "{key}");
    }
    assert_eq!(defaults.bool("wkc.strip.clock_12h"), Some(true));
    assert_eq!(defaults.bool("wkc.duel.no_party"), Some(true));
    let ints = |key: &str| -> Vec<i64> {
        defaults
            .list(key)
            .unwrap()
            .iter()
            .map(|value| match value {
                cs_profile::ProfileValue::Int(value) => *value,
                other => panic!("{key}: {other:?}"),
            })
            .collect()
    };
    assert_eq!(ints("wkc.timer.rise"), [0, 2, 4, 3, 2]);
    for key in [
        "wkc.war_map",
        "wkc.objective_flags",
        "wkc.objective_sound",
        "wkc.titles",
    ] {
        assert_eq!(defaults.list(key).map(<[_]>::len), Some(0), "{key}");
    }

    let load = |contents: String| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['wkc']",
            )
            .with("profile/wkc.toml", contents);
        Profile::load(&source, &schema, &tables)
    };
    let loaded = load(
        "[wkc]\nwait_timeout = 3600.0\n[wkc.timer]\nslots = 8\nrise = [-128, 127, 0, 0, 0, 0, 0, 0]\n\
         [wkc.report]\nmax_bytes = 64\n[wkc.catapult]\ny = -16384"
            .into(),
    )
    .unwrap();
    assert_eq!(loaded.int("wkc.timer.slots"), Some(8));
    assert_eq!(loaded.float("wkc.wait_timeout"), Some(3600.0));
    // WKC-081A (Q-2519): `text` and its string ID.
    let loaded_votes = load("[wkc.report]\nvotes = 'text'\nvotes_text = 'fixture.votes'".into()).unwrap();
    assert_eq!(loaded_votes.str("wkc.report.votes"), Some("text"));
    assert_eq!(loaded_votes.str("wkc.report.votes_text"), Some("fixture.votes"));
    // WKC-080 (Q-2533): the reported box's string ID.
    let loaded_reported = load("[wkc.report]\nreported = 'fixture.reported'".into()).unwrap();
    assert_eq!(
        loaded_reported.str("wkc.report.reported"),
        Some("fixture.reported")
    );
    // WKC-081 (Q-2555): the two page texts' string IDs.
    let loaded_pages =
        load("[wkc.report]\npage_text = 'fixture.page'\npages_text = 'fixture.pages'".into()).unwrap();
    assert_eq!(loaded_pages.str("wkc.report.page_text"), Some("fixture.page"));
    assert_eq!(loaded_pages.str("wkc.report.pages_text"), Some("fixture.pages"));
    // WKC-021 (Q-1918): `default_owner` is an optional owner (u8) on a war map row.
    let war_map = |extra: &str| format!("[[wkc.war_map]]\nwindow = 'minimap'\nzones = [14]\n{extra}");
    let loaded = load(war_map("default_owner = 255")).unwrap();
    let row = &loaded.list("wkc.war_map").unwrap()[0];
    let cs_profile::ProfileValue::Record(fields) = row else {
        panic!("{row:?}")
    };
    assert_eq!(
        fields.get("default_owner"),
        Some(&cs_profile::ProfileValue::Int(255))
    );
    let loaded = load(war_map("")).unwrap();
    let cs_profile::ProfileValue::Record(fields) = &loaded.list("wkc.war_map").unwrap()[0] else {
        panic!()
    };
    assert!(!fields.contains_key("default_owner"));
    let title = |n: usize| -> String {
        (0..n)
            .map(|title| format!("{{title = {title}, text = 'fixture.title'}}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    for invalid in [
        "[wkc.timer]\nslots = 0".to_owned(),
        "[wkc.report]\nvotes = 'all'".into(),
        "[wkc.report]\nvotes_text = 5".into(),
        "[wkc.report]\npage_text = 5".into(),
        "[wkc.report]\npages_text = 5".into(),
        "[wkc.timer]\nslots = 9".into(),
        "[wkc.timer]\nrise = [128]".into(),
        "[wkc.timer]\nrise = [0, 0, 0, 0, 0, 0, 0, 0, 0]".into(),
        "[wkc]\nwait_timeout = 0.0".into(),
        "[wkc]\nwait_timeout = 3601.0".into(),
        "[wkc]\nobjective_route = 'banner'".into(),
        "[wkc.report]\nmax_bytes = 65".into(),
        "[wkc.catapult]\ny = 16385".into(),
        "[wkc.cloak]\nmode = 'list'".into(),
        "[wkc.cloak]\nflip = 121.0".into(),
        format!("[wkc]\ntitles = [{}]", title(65)),
        "[wkc]\nobjective_flags = [{war = 1, index = 0, slot = 0, textures = []}]".into(),
        "[wkc]\nobjective_sound = [{war = 0, owner = 'enemy', sound = 1}]".into(),
        war_map("default_owner = 256"),
        war_map("default_owner = -1"),
    ] {
        assert!(load(invalid.clone()).is_err(), "{invalid}");
    }
    assert!(load(format!("[wkc]\ntitles = [{}]", title(64))).is_ok());
}

// WKC-108A (Q-2497): `wkc.cloak.black_refused` in `profile/wkc.toml` is an optional string ID, unset (no box) by default.
#[test]
fn wkc_108a_q2497_black_refused_is_an_optional_string_id() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let key = "wkc.cloak.black_refused";
    assert_eq!(
        Profile::defaults(&schema, &tables).get(key),
        Some(&cs_profile::ProfileValue::Unset)
    );
    let load = |contents: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['wkc']",
            )
            .with("profile/wkc.toml", contents.to_owned());
        Profile::load(&source, &schema, &tables)
    };
    let loaded = load("[wkc.cloak]\nblack_refused = 'fixture.black'").unwrap();
    assert_eq!(loaded.str(key), Some("fixture.black"));
    for invalid in ["black_refused = 7", "black_refused = ['fixture.black']"] {
        assert!(load(&format!("[wkc.cloak]\n{invalid}")).is_err(), "{invalid}");
    }
}
