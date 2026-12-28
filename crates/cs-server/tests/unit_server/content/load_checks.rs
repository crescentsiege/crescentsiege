//! What the loaded release hands the rest of the server (SRV-004): the profile's character retention windows
//! (CHA-003, CHA-004), the release's counts in `check-content`'s report (SRV-002) and the problems the release loop
//! records (SRV-004, PKG-034).

use super::*;

/// CHA-003, CHA-004: `characters.name_hold_days` and `characters.purge_days` reach the storage configuration
/// from the loaded profile; without them the defaults (7 and 30 days) hold.
#[test]
fn cha_003_004_the_retention_windows_come_from_the_loaded_profile() {
    let _timed = Timed::start("cha_003_retention");
    let release = Content::new()
        .part("characters", "name_hold_days = 3\npurge_days = 11\n")
        .build();
    let content = load_content(&content_config(&release.root)).unwrap();
    let retention = content.retention_config();
    assert_eq!((retention.name_hold_days, retention.purge_days), (3, 11));
    let release = Content::new().build();
    let retention = load_content(&content_config(&release.root))
        .unwrap()
        .retention_config();
    assert_eq!((retention.name_hold_days, retention.purge_days), (7, 30));
}

/// STR-031, STR-032 (CHA-008): the character name rule and the blocked-word filter are the loaded profile's:
/// `strings.name.max_bytes` 6 refuses a 7-byte name the default rule takes, and `tables/name_filter` blocks its
/// word, which the empty default filter lets through.
#[test]
fn str_031_032_the_name_rule_and_filter_come_from_the_loaded_profile() {
    use cs_formats::strings::player::NameUse;
    let _timed = Timed::start("str_031_name_rule");
    let release = Content::new()
        .part("strings", "[name]\nmax_bytes = 6\nmax_graphemes = 6\n")
        .file("tables/name_filter.toml", "[[row]]\nword = \"Admin\"\n")
        .build();
    let content = load_content(&content_config(&release.root)).unwrap();
    let rule = content.name_rule();
    assert!(rule.check("Sixsix").is_ok());
    assert!(rule.check("Sevense").is_err());
    let filter = content.name_filter();
    assert!(filter.is_blocked(NameUse::Character, "Admin"));
    assert!(!filter.is_blocked(NameUse::Character, "Sixsix"));
}

/// SRV-004: the server's profile source reads a release asset of exactly the caller's byte limit and refuses one
/// a byte over it as too large, by the size the release records.
#[test]
fn srv_004_the_profile_source_reads_an_asset_at_its_limit_and_refuses_one_over() {
    use cs_profile::{ProfileSource, SourceError};
    use cs_server::content::ServerProfileSource;
    let _timed = Timed::start("srv_004_source_limit");
    let release = Content::new().build();
    let content = load_content(&content_config(&release.root)).unwrap();
    let source = ServerProfileSource(&content.resolver);
    let id = "profile/profile.toml";
    let key: AssetId = id.parse().unwrap();
    let size = usize::try_from(content.resolver.get(&key).unwrap().entry().size).unwrap();
    assert!(size > 1);
    assert_eq!(source.read(id, size).unwrap().len(), size);
    assert_eq!(source.read(id, size + 1).unwrap().len(), size);
    assert!(
        matches!(source.read(id, size - 1), Err(SourceError::TooLarge { len, max, .. }) if len == size as u64 && max == size - 1)
    );
}

/// SRV-002, SRV-004: a compiled table whose reference does not resolve is reported, and the profile is then
/// recovered with reference checks deferred, so `check-content` goes on to report the release's other problems
/// too: here a spawn of a template no table has.
#[test]
fn srv_002_a_table_reference_problem_does_not_hide_the_other_problems() {
    let _timed = Timed::start("srv_002_deferred_references");
    let found = problems(&table_reference_and_spawn());
    assert!(found.iter().any(|problem| problem.contains("races")), "{found:?}");
    assert!(found.iter().any(|problem| problem.contains("77")), "{found:?}");
}

/// A release whose race names class 9, which the classes table lacks, and whose zone spawns template 77, which
/// no table has.
fn table_reference_and_spawn() -> Content {
    Content::new()
        .file("tables/nations.toml", "[[row]]\nid = 1\nname = 'nation.one'\n")
        .file(
            "tables/classes.toml",
            "[[row]]\nid = 1\nname = 'class.one'\ncreate_slot = 1\nfavoured = []\n",
        )
        .file(
            "tables/races.toml",
            "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 9\nlooks = 0\n",
        )
        .zone("[[spawn]]\ntemplate = 77\nposition = [8.0, 0.0, 8.0]\n")
}

/// A release whose profile names a texture the release lacks (`iwn.icon_missing`, a reference check the
/// profile loader defers) and whose template 72 names look 4, which the client `looks` table lacks.
fn missing_icon_and_broken_look() -> Content {
    Content::new()
        .file(
            "profile/ui/items.toml",
            "[iwn]\nicon_missing = 'textures/synthetic-missing.ktx2'\n",
        )
        .templates("[[row]]\nid = 72\nkind = 'monster'\nlook = 4\n")
        .file(
            "tables/looks.toml",
            "[[row]]\nid = 3\ncharacter = 'characters/synthetic.cschr'\n",
        )
}

/// SRV-002 (Q-2232): a failed profile load that is not in a compiled table does not stop `check-content`'s other
/// checks: they run on the profile loaded again with deferred references, so one run reports both the missing
/// texture and the template's broken look, each once. The release is still refused.
#[test]
fn srv_002_a_profile_failure_does_not_hide_the_other_problems() {
    let _timed = Timed::start("srv_002_profile_recovery");
    let found = problems(&missing_icon_and_broken_look());
    let icon: Vec<_> = found
        .iter()
        .filter(|problem| problem.contains("iwn.icon_missing"))
        .collect();
    assert_eq!(icon.len(), 1, "{found:?}");
    assert!(icon[0].contains("synthetic-missing.ktx2"), "{found:?}");
    let look: Vec<_> = found.iter().filter(|problem| problem.contains("look")).collect();
    assert_eq!(look.len(), 1, "{found:?}");
    assert!(look[0].contains('4') && look[0].contains("72"), "{found:?}");
}

/// SRV-004 (Q-2232 is `check-content`'s): start-up keeps the compiled-table recovery. It refuses the release
/// with the missing texture at its profile failure, so the template's look is not checked; after a compiled-table
/// failure it still checks the rest and names the spawn too.
#[test]
fn srv_004_start_up_recovers_the_profile_only_after_a_compiled_table_failure() {
    let _timed = Timed::start("srv_004_profile_refusal");
    let start = |content: Content| {
        let release = content.build();
        load_content(&content_config(&release.root))
            .unwrap_err()
            .to_string()
    };
    let error = start(missing_icon_and_broken_look());
    assert!(error.contains("iwn.icon_missing"), "{error}");
    assert!(!error.contains("look"), "{error}");
    let error = start(table_reference_and_spawn());
    assert!(error.contains("races") && error.contains("77"), "{error}");
}

/// SRV-002 (Q-2232): a profile problem that the deferred load still finds (`ground.model` naming a table, where
/// a shape mesh belongs) leaves no profile to check the rest with: `check-content` reports that problem once,
/// does not crash, and the checks that need the profile (the template's look) do not run.
#[test]
fn srv_002_a_profile_that_does_not_load_with_deferred_references_is_reported_once() {
    let _timed = Timed::start("srv_002_profile_unrecovered");
    let content = Content::new()
        .part("items", "[ground]\nmodel = 'tables/zones.cstbl'\n")
        .templates("[[row]]\nid = 72\nkind = 'monster'\nlook = 4\n")
        .file(
            "tables/looks.toml",
            "[[row]]\nid = 3\ncharacter = 'characters/synthetic.cschr'\n",
        );
    let found = problems(&content);
    let model: Vec<_> = found
        .iter()
        .filter(|problem| problem.contains("ground.model"))
        .collect();
    assert_eq!(model.len(), 1, "{found:?}");
    assert!(model[0].contains("expected a shape mesh asset"), "{found:?}");
    assert!(!found.iter().any(|problem| problem.contains("look")), "{found:?}");
}

/// SRV-004 (PKG-040): an unsigned release whose realm is not the configured one is refused at load, and
/// `check-content` reports the mismatch.
#[test]
fn srv_004_a_release_of_another_realm_than_the_configured_one_is_refused() {
    let _timed = Timed::start("srv_004_realm_mismatch");
    let release = Content::new().build();
    let mut config = content_config(&release.root);
    config.realm = "other-realm".parse().unwrap();
    let error = load_content(&config).unwrap_err();
    assert!(
        matches!(error, ContentError::Validation(ref text) if text.contains("does not match configured realm")),
        "{error}"
    );
    let report = check_content(&config).unwrap();
    assert!(
        report
            .problems
            .iter()
            .any(|problem| problem.to_string().contains("does not match configured realm")),
        "{:?}",
        report.problems
    );
}

/// SRV-002: `character move` reads the zones table from the release: opening its context for hosted zone 1
/// succeeds, and for a zone the table lacks it is refused as not hosted.
#[test]
fn srv_002_character_move_reads_the_zones_table_of_the_release() {
    use cs_server::admin::{self, AdminCommand, AdminContext};
    let _timed = Timed::start("srv_002_move_zones");
    let release = Content::new().build();
    let config = World::config(&release, |_| ());
    let work = TempDir::new().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    crate::unlocked(|| admin::migrate(&db, None, &mut Vec::new())).unwrap();
    crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::Move(1))).unwrap();
    let refused =
        crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::Move(77))).unwrap_err();
    assert!(refused.to_string().contains("zone 77 is not hosted"), "{refused}");
}

/// ARCH-055: a rule asset returning a name the schema does not know fails the profile load, naming the file and
/// the rule, on the server as in the packer (not only when the rule host is built); a known rule beside it binds.
#[test]
fn arch_055_a_rule_name_the_schema_does_not_know_fails_the_server_load() {
    let _timed = Timed::start("arch_055_unknown_rule");
    let content = Content::new().rules(
        "return {\n    hit_chance = function() return \"normal\" end,\n    synthetic_unknown_rule = function() return 1 end,\n}\n",
    );
    let found = problems(&content);
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("profile/rules/unit.luau")
                && problem.contains("the engine defines no rule `synthetic_unknown_rule`")),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|problem| problem.contains("hit_chance")),
        "{found:?}"
    );
}

/// SRV-004: a declared profile with no `profile/` assets is the empty profile and is accepted, so the release's
/// other checks run on it: `check-content` reports the missing zones table, and load refuses the release for it.
#[test]
fn srv_004_a_declared_profile_without_profile_assets_is_checked_as_the_empty_profile() {
    let _timed = Timed::start("srv_004_empty_profile");
    let (_dir, root) = bare_release(Some(PROFILE_API.major));
    let config = content_config(&root);
    let report = check_content(&config).unwrap();
    let found: Vec<_> = report.problems.iter().map(ToString::to_string).collect();
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("missing zones table")),
        "{found:?}"
    );
    let refused = load_content(&config).err().unwrap().to_string();
    assert!(refused.contains("missing zones table"), "{refused}");
}

/// SRV-002: `check-content` counts the server-side assets it checked: a server events set and a server raw
/// asset count one each, a client-only asset none.
#[test]
fn srv_002_check_content_counts_each_server_side_asset_once() {
    let _timed = Timed::start("srv_002_asset_count");
    let checked = |content: Content| {
        let release = content.build();
        let report = check_content(&content_config(&release.root)).unwrap();
        assert!(report.is_ok(), "{:?}", report.problems);
        report.assets_checked
    };
    let events = |content: Content| {
        content.asset(
            "events/global.csevt",
            AssetKind::Events,
            Role::Server,
            b"format = 1\n[[event]]\nid = 9\n".to_vec(),
        )
    };
    let base = checked(Content::new());
    assert_eq!(checked(events(Content::new())), base + 1);
    let raw =
        |content: Content, role| content.asset("data/synthetic.bin", AssetKind::Raw, role, vec![1, 2, 3]);
    assert_eq!(checked(raw(events(Content::new()), Role::Server)), base + 2);
    assert_eq!(checked(raw(events(Content::new()), Role::Client)), base + 1);
}

/// SVD-004 (TBL-022): the server checks a template's `look` against the release's `looks` table, a client-role
/// table it reads for the check: look 3 names a row, look 4 none and is reported, naming the column and key.
#[test]
fn svd_004_a_template_look_is_checked_against_the_client_looks_table() {
    let _timed = Timed::start("svd_004_client_looks");
    let content = Content::new()
        .templates(
            "[[row]]\nid = 71\nkind = 'monster'\nlook = 3\n[[row]]\nid = 72\nkind = 'monster'\nlook = 4\n",
        )
        .file(
            "tables/looks.toml",
            "[[row]]\nid = 3\ncharacter = 'characters/synthetic.cschr'\n",
        );
    let found: Vec<_> = problems(&content)
        .into_iter()
        .filter(|problem| problem.contains("look"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains('4') && !found[0].contains("71"), "{found:?}");
}

/// The problems naming `id`, but for the rule host's own table load (`rule tables: ...`).
fn asset_problems(found: &[String], id: &str) -> Vec<String> {
    found
        .iter()
        .filter(|problem| problem.contains(id) && !problem.starts_with("rule tables"))
        .cloned()
        .collect()
}

/// SVD-004 (PKG-034): only client-role assets of kind `table` are read as reference tables: a client raw asset
/// at a reference table's path is reported as the wrong kind, and is not decoded as a table.
#[test]
fn svd_004_a_client_asset_of_another_kind_is_not_read_as_a_reference_table() {
    let _timed = Timed::start("svd_004_client_kind");
    let id = "tables/portraits.cstbl";
    let content = Content::new().asset(id, AssetKind::Raw, Role::Client, b"not a table".to_vec());
    assert_eq!(
        asset_problems(&problems(&content), id),
        [format!("{id}: expected kind table, found raw")]
    );
}

/// WLD-001 (SRV-004, PKG-034): a zone row's `server` column must name a zone asset of role `server`: zone 3's
/// server file is role `both`, and the row is reported, naming the column, the asset and what it found.
#[test]
fn wld_001_a_zone_server_file_of_another_role_is_refused_for_the_row() {
    let _timed = Timed::start("wld_001_server_role");
    let zones = format!(
        "{}\n[[row]]\nid = 3\nname = \"zone.synthetic.name\"\nlabel = \"zone.synthetic.label\"\n\
         zone = \"zones/synthetic.cszone\"\nenvironment = \"environment/synthetic.csenv\"\n\
         server = \"zones/third.cszsrv\"\n",
        include_str!("../../../../cs-testdata/fixtures/world/zones.toml")
    );
    let content = Content::new().file("tables/zones.toml", &zones).asset(
        "zones/third.cszsrv",
        AssetKind::Zone,
        Role::Both,
        b"format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n".to_vec(),
    );
    let found = problems(&content);
    assert!(
        found.iter().any(|problem| problem.contains("row 3 column server")
            && problem.contains("zones/third.cszsrv must have kind zone and role server")),
        "{found:?}"
    );
    // The asset itself is reported too: a `.cszsrv` file requires role `server` (PKG-034).
    assert!(
        found.iter().any(|problem| problem.contains("zones/third.cszsrv")
            && problem.contains("requires role server (found both)")),
        "{found:?}"
    );
}

/// PKG-034: the world weather file is a profile asset of role `server`; as such it passes the release's kind and
/// role checks, and as a raw asset it is reported as the wrong kind.
#[test]
fn pkg_034_the_world_weather_file_must_be_a_server_profile_asset() {
    let _timed = Timed::start("pkg_034_weather_kind");
    const WEATHER: &str = "format = 1\n[weather]\npresets = [{ id = 1, weight = 1, intensity = [50, 50] }]\n\
                           interval = [300, 300]\n";
    let found = problems(&Content::new().file("profile/world/weather.toml", WEATHER));
    assert!(
        !found.iter().any(|problem| problem.contains("weather.toml")),
        "{found:?}"
    );
    let raw = Content::new().asset(
        "profile/world/weather.toml",
        AssetKind::Raw,
        Role::Server,
        WEATHER.as_bytes().to_vec(),
    );
    let found = problems(&raw);
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("profile/world/weather.toml")
                && problem.contains("expected kind profile, found raw")),
        "{found:?}"
    );
}

/// TST-041 (SVD-004): `check-content` reports a client table it cannot open once: a broken reference table
/// (`portraits`) where the reference check read it, and a broken client table no server check reads where the
/// window binding check reads it.
#[test]
fn tst_041_a_broken_client_table_is_reported_once() {
    let _timed = Timed::start("tst_041_client_table_once");
    let broken = |id: &str| {
        Content::new().asset(
            id,
            AssetKind::Table,
            Role::Client,
            b"not a compiled table".to_vec(),
        )
    };
    for id in ["tables/portraits.cstbl", "tables/synthetic_extra.cstbl"] {
        let found = problems(&broken(id));
        assert_eq!(asset_problems(&found, id).len(), 1, "{id}: {found:?}");
    }
}

/// SVD-006 (STR-004): an event's `text` must name a string the release holds, in a strings table of role
/// `client` or `both`: with the table it passes in either role, and without it the event is reported.
#[test]
fn svd_006_an_event_text_resolves_in_a_client_or_shared_strings_table() {
    use cs_formats::strings;
    let _timed = Timed::start("svd_006_event_strings");
    let events = || {
        Content::new().asset(
            "events/global.csevt",
            AssetKind::Events,
            Role::Server,
            b"format = 1\n[[event]]\nid = 9\ndo = [{op = 'say', text = 'test.answer'}]\n".to_vec(),
        )
    };
    let table = strings::parse_source("en", "test", b"test.answer = 'answer'\n").unwrap();
    let bytes = strings::write(&table).unwrap();
    for role in [Role::Client, Role::Both] {
        let content = events().asset("strings/en/test.csstr", AssetKind::Strings, role, bytes.clone());
        assert_eq!(problems(&content), Vec::<String>::new(), "{role:?}");
    }
    let found = problems(&events());
    assert!(
        found.iter().any(|problem| problem.contains("test.answer")),
        "{found:?}"
    );
}

/// SRV-001: `[content].path` may name the release folder or a release file in it. A file in `channels/` reads
/// its blobs from the folder above; a file anywhere else, from its own folder.
#[test]
fn srv_001_content_path_may_name_the_release_folder_or_a_release_file() {
    let _timed = Timed::start("srv_001_content_path");
    let release = Content::new().build();
    let mut config = content_config(&release.root);
    load_content(&config).unwrap();
    config.path = release.root.join("channels").join("live.release");
    load_content(&config).unwrap();
    let copied = release.root.join("live-copy.release");
    fs::copy(&config.path, &copied).unwrap();
    config.path = copied;
    load_content(&config).unwrap();
}

/// SRV-001 (the cache's `current` marker, specs/10): a release folder without `channels/<channel>.release` is
/// read through its `current` file (at most 4,096 bytes), which names the release file relative to the folder;
/// an empty marker names nothing, and the channel's release is reported missing.
#[test]
fn srv_001_a_release_folder_is_read_through_its_current_marker() {
    let _timed = Timed::start("srv_001_current_marker");
    let release = Content::new().build();
    let config = content_config(&release.root);
    let channel = release.root.join("channels").join("live.release");
    fs::create_dir_all(release.root.join("releases")).unwrap();
    fs::rename(&channel, release.root.join("releases").join("one.release")).unwrap();
    fs::write(release.root.join("current"), "releases/one.release\n").unwrap();
    load_content(&config).unwrap();
    // The marker is read up to 4,096 bytes: one of exactly that size is read, one a byte longer refused.
    let padded = format!("{:<4096}", "releases/one.release");
    fs::write(release.root.join("current"), &padded).unwrap();
    load_content(&config).unwrap();
    fs::write(release.root.join("current"), format!("{padded} ")).unwrap();
    let refused = load_content(&config).err().unwrap();
    assert!(
        matches!(refused, ContentError::FileTooLarge { max_bytes: 4096, .. }),
        "{refused}"
    );
    fs::write(release.root.join("current"), "  \n").unwrap();
    let missing = load_content(&config).err().unwrap();
    assert!(
        matches!(missing, ContentError::MissingRelease(ref path) if path == &channel),
        "{missing}"
    );
}
