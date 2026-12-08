#![cfg(feature = "schema")]

#[path = "../protocol/codegen.rs"]
mod codegen;
#[path = "../src/schema/model.rs"]
mod model;

use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use cs_proto::schema::{MESSAGE_SCHEMA, check_compatibility};
use cs_proto::{MessageClass, SessionState};

const BASE: &str = include_str!("fixtures/v1_0.toml");
const NEXT: &str = include_str!("fixtures/v1_1.toml");

#[test]
fn t_ver_02_accepts_compatible_minors_and_new_majors() {
    assert!(check_compatibility(BASE, NEXT).unwrap().is_empty());
    assert!(
        check_compatibility(MESSAGE_SCHEMA, MESSAGE_SCHEMA)
            .unwrap()
            .is_empty()
    );
    let changed = NEXT
        .replace("major = 1", "major = 2")
        .replace("type = \"Mode\"", "type = \"u16\"");
    assert!(check_compatibility(BASE, &changed).unwrap().is_empty());
}

#[test]
fn t_ver_02_checks_tagged_enum_payloads_and_wkc_extensions() {
    let changed = MESSAGE_SCHEMA.replace("payload = \"string<2048>\"", "payload = \"string<2047>\"");
    let issues = check_compatibility(MESSAGE_SCHEMA, &changed).unwrap();
    assert!(issues.iter().any(|issue| issue.subject == "Text.Literal"));

    for invalid in ["Text", "CharState", "UnknownType"] {
        let changed = MESSAGE_SCHEMA.replace("payload = \"TextStr\"", &format!("payload = \"{invalid}\""));
        assert!(model::Schema::parse(&changed).unwrap().validate().is_err());
    }

    let extension = MESSAGE_SCHEMA.replacen("minor = 0", "minor = 1", 1).replace(
        "{ name = \"Failed\", value = 36, since = 0 },",
        "{ name = \"Failed\", value = 36, since = 0 },\n    { name = \"NewResult\", value = 37, since = 1 },",
    );
    assert!(extension.contains("NewResult"));
    assert!(
        check_compatibility(MESSAGE_SCHEMA, &extension)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn t_ver_02_hello_and_hello_ok_changes_require_a_major_version() {
    for (name, following_id) in [("Hello", "0x0002"), ("HelloOk", "0x0003")] {
        let after = format!("\n]\n\n[[messages]]\nid = {following_id}");
        let candidate = MESSAGE_SCHEMA.replace(
            &after,
            &format!(
                "\n    {{ name = \"extra\", type = \"option<u8>\", since = 1, trailing = true }},{after}"
            ),
        );
        let minor_bump = candidate.replacen("minor = 0", "minor = 1", 1);
        let issues = check_compatibility(MESSAGE_SCHEMA, &minor_bump).unwrap();
        assert!(
            issues
                .iter()
                .any(|issue| issue.subject == format!("{name}.extra"))
        );

        let major_bump = candidate.replacen("major = 1", "major = 2", 1).replace(
            "type = \"option<u8>\", since = 1",
            "type = \"option<u8>\", since = 0",
        );
        assert!(
            check_compatibility(MESSAGE_SCHEMA, &major_bump)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn t_ver_01_hello_codecs_use_minor_zero_even_with_newer_enum_values() {
    let newer_platform = MESSAGE_SCHEMA.replacen("minor = 0", "minor = 1", 1).replace(
        "{ name = \"Other\", value = 3, since = 0 },",
        "{ name = \"Other\", value = 3, since = 0 },\n    { name = \"NewPlatform\", value = 4, since = 1 },",
    );
    let schema = model::Schema::parse(&newer_platform).unwrap();
    let code = codegen::generate(&schema, &schema.validate().unwrap()).unwrap();
    for (name, id) in [("Hello", 1), ("HelloOk", 2)] {
        assert!(code.contains(&format!(
            "Self::{name}(value) => <{name} as crate::wire::Wire>::write(value, out, 0)"
        )));
        assert!(code.contains(&format!("{id:#06x} => crate::wire::decode::<{name}>(body, 0,")));
    }
}

#[test]
fn t_ver_02_reports_each_breaking_edit() {
    let reordered = NEXT.replace(
        "{ name = \"enabled\", type = \"bool\", since = 0 },\n    { name = \"delta\", type = \"i16\", since = 0 },",
        "{ name = \"delta\", type = \"i16\", since = 0 },\n    { name = \"enabled\", type = \"bool\", since = 0 },",
    );
    let broken = reordered
        .replace("{ name = \"point\", type = \"vec3\", since = 0 },\n    ", "")
        .replace("name = \"AddedMessage\"", "name = \"Replacement\"")
        .replace("id = 4\nname = \"Replacement\"", "id = 2\nname = \"Replacement\"")
        .replace("id = 2\nname = \"Reply\"", "id = 5\nname = \"Reply\"")
        .replace(
            "name = \"mode\", type = \"Mode\"",
            "name = \"mode\", type = \"u16\"",
        )
        .replace(
            "name = \"note\", type = \"option<string<32>>\", since = 1, trailing = true",
            "name = \"note\", type = \"string<32>\", since = 1",
        )
        .replace("name = \"First\", value = 258", "name = \"First\", value = 257")
        .replace(
            "{ name = \"Second\", value = 260, since = 0 },",
            "{ name = \"Third\", value = 261, since = 1 },",
        );
    let issues = check_compatibility(BASE, &broken).unwrap();
    for (subject, detail) in [
        ("Scalars.point", "field removed"),
        ("Scalars.delta", "field reordered"),
        ("Sample.mode", "field type or bound changed"),
        (
            "Sample.note",
            "only a trailing optional message field may be added",
        ),
        ("Replacement", "reused"),
        ("Reply", "message ID changed"),
        ("Closed.First", "discriminant changed"),
        ("Closed.Second", "enum value removed"),
        ("Closed.Third", "value added to a closed enum"),
    ] {
        assert!(
            issues
                .iter()
                .any(|issue| issue.subject == subject && issue.detail.contains(detail)),
            "{subject}: {detail} missing from {issues:?}"
        );
    }

    let smaller = MESSAGE_SCHEMA.replace(
        "type = \"string<128>\", since = 0, sensitive",
        "type = \"string<127>\", since = 0, sensitive",
    );
    let issues = check_compatibility(MESSAGE_SCHEMA, &smaller).unwrap();
    assert!(
        issues
            .iter()
            .any(|issue| issue.subject == "Login.password" && issue.detail.contains("bound"))
    );
    assert!(
        issues
            .iter()
            .any(|issue| issue.subject == "CreateAccount.password" && issue.detail.contains("bound"))
    );
}

#[test]
fn t_ver_02_checks_enum_order_field_suffix_and_introduction_versions() {
    for (candidate, subject, detail) in [
        (NEXT.replace(
            "{ name = \"Initial\", value = 0, since = 0 },\n    { name = \"Added\", value = 1, since = 1 },",
            "{ name = \"Added\", value = 1, since = 1 },\n    { name = \"Initial\", value = 0, since = 0 },",
        ), "Mode.Added", "must append"),
        (NEXT.replace("value = 1, since = 1", "value = 1, since = 0"), "Mode.Added", "newer than the baseline"),
        (NEXT.replace("type = \"option<string<32>>\", since = 1", "type = \"option<string<32>>\", since = 0"), "Sample.note", "newer than the baseline"),
        (NEXT.replace("    { name = \"mode\", type = \"Mode\", since = 0 },\n    { name = \"note\", type = \"option<string<32>>\", since = 1, trailing = true },",
            "    { name = \"note\", type = \"option<string<32>>\", since = 1, trailing = true },\n    { name = \"mode\", type = \"Mode\", since = 0 },"),
            "Sample.note", "only a trailing optional message field"),
        (NEXT.replace("since = 1\nfields = []", "since = 0\nfields = []"), "AddedMessage", "newer than the baseline"),
        (NEXT.replace("minor = 1", "minor = 2").replace("extensible = true", "extensible = false"), "Mode", "extensibility changed"),
        (NEXT.replace("repr = \"u8\"", "repr = \"u16\""), "Mode", "representation changed"),
    ] {
        let issues = check_compatibility(BASE, &candidate).unwrap();
        assert!(issues.iter().any(|issue| issue.subject == subject && issue.detail.contains(detail)), "{subject}: {detail} missing from {issues:?}");
    }
    let (_, omitted) = NEXT.split_once("[[messages]]\nid = 1").unwrap();
    let (before, _) = NEXT.split_once("[[messages]]\nid = 1").unwrap();
    let (_, rest) = omitted.split_once("[[messages]]\nid = 2").unwrap();
    let without_message = format!("{before}[[messages]]\nid = 2{rest}");
    let issues = check_compatibility(BASE, &without_message).unwrap();
    assert!(
        issues
            .iter()
            .any(|issue| issue.subject == "Sample" && issue.detail == "message removed")
    );
}

#[test]
fn schema_validation_rejects_reserved_ids_bad_types_and_cycles() {
    for candidate in [
        NEXT.replace("id = 4", "id = 0x6fff"),
        NEXT.replace("type = \"Mode\"", "type = \"Missing\""),
        NEXT.replace("type = \"Mode\"", "type = \"string<65536>\""),
        NEXT.replace("type = \"Mode\"", "type = \"Cycle\"")
            + "\n[[aliases]]\nname = \"Cycle\"\ntype = \"list<Cycle, 1>\"\n",
    ] {
        match check_compatibility(BASE, &candidate) {
            Ok(issues) => assert!(issues.iter().any(|issue| issue.subject == "candidate schema")),
            Err(error) => assert!(matches!(error, cs_proto::schema::SchemaError::Parse(_))),
        }
    }
}

#[test]
fn ver_003_rejects_later_minor_struct_fields_and_closed_enum_values() {
    let candidate = MESSAGE_SCHEMA.replace("minor = 0", "minor = 1").replace(
        "name = \"major\", type = \"u16\", since = 0",
        "name = \"major\", type = \"u16\", since = 1",
    );
    let schema = model::Schema::parse(&candidate).unwrap();
    assert!(
        schema
            .validate()
            .unwrap_err()
            .to_string()
            .contains("struct field ProtocolVersion.major must be present from minor 0")
    );

    let candidate = NEXT.replace(
        "name = \"First\", value = 258, since = 0",
        "name = \"First\", value = 258, since = 1",
    );
    let schema = model::Schema::parse(&candidate).unwrap();
    assert!(
        schema
            .validate()
            .unwrap_err()
            .to_string()
            .contains("closed enum variant Closed.First must be present from minor 0")
    );
}

#[test]
fn t_ver_02_current_schema_matches_latest_release() -> Result<(), Box<dyn Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("protocol/released");
    let files = fs::read_dir(dir)?.map(|entry| entry.map(|entry| entry.path()));
    let Some((version, path)) = newest_release(files.collect::<Result<Vec<_>, _>>()?)? else {
        // Protocol 1.0 is unreleased. With no released baseline this check passes trivially.
        return Ok(());
    };
    let baseline = fs::read_to_string(&path)?;
    let recorded = model::Schema::parse(&baseline)?.version;
    assert_eq!(version, (recorded.major, recorded.minor), "{}", path.display());
    let issues = check_compatibility(&baseline, MESSAGE_SCHEMA)?;
    let details = issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(issues.is_empty(), "{}\n{details}", path.display());
    Ok(())
}

type Release = ((u16, u16), PathBuf);

fn newest_release(paths: impl IntoIterator<Item = PathBuf>) -> Result<Option<Release>, Box<dyn Error>> {
    let mut newest = None;
    for path in paths {
        if path.extension().and_then(|extension| extension.to_str()) != Some("toml") {
            continue;
        }
        let (major, minor) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.split_once('.'))
            .ok_or_else(|| {
                format!(
                    "expected <major>.<minor>.toml release filename, found {}",
                    path.display()
                )
            })?;
        let version = (major.parse::<u16>()?, minor.parse::<u16>()?);
        if newest.as_ref().is_none_or(|(current, _)| version > *current) {
            newest = Some((version, path));
        }
    }
    Ok(newest)
}

#[test]
fn ver_006_release_baselines_sort_numerically() {
    let paths = ["README.md", "1.9.toml", "1.10.toml", "1.2.toml"];
    let selected = newest_release(paths.into_iter().map(PathBuf::from)).unwrap();
    assert_eq!(selected, Some(((1, 10), PathBuf::from("1.10.toml"))));
    let paths = ["10.0.toml", "9.200.toml"];
    let selected = newest_release(paths.into_iter().map(PathBuf::from)).unwrap();
    assert_eq!(selected, Some(((10, 0), PathBuf::from("10.0.toml"))));
}

#[test]
fn generated_test_codecs_are_current() -> Result<(), Box<dyn Error>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (stem, source) in [("v1_0", BASE), ("v1_1", NEXT)] {
        let schema = model::Schema::parse(source)?;
        let generated = codegen::generate(&schema, &schema.validate()?)?;
        let path = fixtures.join(format!("{stem}.rs"));
        if std::env::var_os("CS_PROTO_UPDATE_FIXTURES").as_deref() == Some("1".as_ref()) {
            fs::write(path, generated)?;
        } else {
            assert_eq!(
                fs::read_to_string(path)?,
                generated,
                "{stem} fixture codec is stale"
            );
        }
    }
    Ok(())
}

#[test]
fn t_msg_01_strategy_generator_covers_every_schema_type() -> Result<(), Box<dyn Error>> {
    for source in [MESSAGE_SCHEMA, BASE, NEXT] {
        let schema = model::Schema::parse(source)?;
        schema.validate()?;
        let code = codegen::strategies(&schema)?;
        let names = schema
            .enums
            .iter()
            .map(|definition| &definition.name)
            .chain(schema.structs.iter().map(|definition| &definition.name))
            .chain(schema.messages.iter().map(|message| &message.name));
        for name in names {
            let function = format!("pub fn {name}() -> proptest::strategy::BoxedStrategy<crate::{name}> {{");
            assert_eq!(code.matches(&function).count(), 1, "{name}");
        }
        for message in &schema.messages {
            let arm = format!("        {:#06x} => {}()", message.id, message.name);
            let directions = if message.direction == model::MessageDirection::Both {
                2
            } else {
                1
            };
            assert_eq!(code.matches(&arm).count(), directions, "{}", message.name);
        }
    }
    Ok(())
}
