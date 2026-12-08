//! Client companion declarations through the profile loader (FAM-130, FAM-132).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use cs_profile::{
    MANIFEST_ID, MAX_FILE_BYTES, MemorySource, Origin, Profile, ProfileValue,
    engine::{engine_tables, familiar_profile, profile_schema},
};
use familiar_profile::{FAMILIAR_STRINGS, FILE};

fn load(group: &str, file: &str, contents: &str) -> Result<Profile, cs_profile::LoadError> {
    let source = MemorySource::new()
        .with_deferred_references()
        .with(
            MANIFEST_ID,
            format!("name='familiar-test'\nversion='1.0.0'\nprofile_api='1.19'\n[parts]\nvalues=['{group}']"),
        )
        .with(file, contents);
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
}

#[test]
fn client_file_loads_qualified_controls_and_explicit_values() {
    let profile = load(
        "companions_ui",
        FILE,
        include_str!("fixtures/complete-profile/profile/ui/companions.toml"),
    )
    .unwrap();
    assert_eq!(profile.origin("fam.windows"), Some(&Origin::File(FILE.into())));
    let Some(ProfileValue::Record(windows)) = profile.get("fam.windows") else {
        panic!("expected window map");
    };
    let Some(ProfileValue::Record(bar)) = windows.get("familiar_bar") else {
        panic!("expected window record");
    };
    let Some(ProfileValue::Record(ids)) = bar.get("ids") else {
        panic!("expected control remaps");
    };
    assert_eq!(
        ids.get("group_layout_1/area_slot_0"),
        Some(&"panel/skill_slot".into())
    );
    assert_eq!(ids.get("btn_layout"), Some(&"".into()));
    assert_eq!(profile.get("fam.window.page_offset"), Some(&vec![-4, 6].into()));
    assert_eq!(profile.str("fam.vitals.satiety"), Some("{cur}/{max}"));
    let configured = load("companions_ui", FILE, "[fam.skills]\naim_at_target=[2]").unwrap();
    assert!(familiar_profile::validate_aim_skills(&configured, |id| id == 2).is_ok());
    assert!(familiar_profile::validate_aim_skills(&configured, |_| false).is_err());
}

#[test]
fn client_defaults_and_explicit_empty_commands_are_distinct() {
    let profile = load("companions_ui", FILE, "").unwrap();
    assert_eq!(profile.str("fam.vitals.value"), Some("{cur}/{max}"));
    assert_eq!(profile.str("fam.percent_format"), Some("{value:.2}"));
    assert_eq!(profile.get("fam.vitals.satiety"), Some(&ProfileValue::Unset));
    assert_eq!(profile.get("fam.entity.owner_line"), Some(&ProfileValue::Unset));
    assert_eq!(profile.get("fam.commands.list"), Some(&ProfileValue::Unset));
    assert_eq!(profile.int("fam.bar.slots"), Some(8));
    let profile = load("companions_ui", FILE, "[fam.commands]\nlist=[]").unwrap();
    assert_eq!(
        profile.get("fam.commands.list"),
        Some(&ProfileValue::List(vec![]))
    );
}

#[test]
fn rejects_wrong_file_and_unsupported_shapes() {
    assert!(load("fam", "profile/fam.toml", "hp_low=20").is_err());
    assert!(load("companions_ui", FILE, "[familiars]\nrevive_hp=20").is_err());
    for contents in [
        "[fam.commands]\ndismiss='test.dismiss'",
        "[fam.commands]\nlist=[{label='test.command',command='stance'}]",
        "[fam.commands]\nlist=[{label='test.command',command='stop',stance='guard'}]",
        "[fam.commands]\nroles=['guard','guard']",
        "[fam.bar]\nkeys=['slot:16']",
        "[fam.bar]\nauto_interval=0.04",
        "[fam.window]\npage_offset=[0]",
        "[fam.vitals]\nrate=inf",
        "[fam]\nhp_low=101",
        "[fam.skills]\naim_at_target=[2,2]",
        "[fam.windows.familiar.ids]\nbtn_state='a//b'",
        "[fam.lines]\nhp_lost={enabled='false'}",
        "[fam.stance_names]\nother='test.stance'",
        "[fam.codes]\nfailed='test.failed'",
    ] {
        assert!(load("companions_ui", FILE, contents).is_err(), "{contents}");
    }
}

#[test]
fn rejects_oversized_and_truncated_toml() {
    assert!(load("companions_ui", FILE, &" ".repeat(MAX_FILE_BYTES + 1)).is_err());
    assert!(load("companions_ui", FILE, "[[fam.commands.list]]\nlabel=\"").is_err());
    let ids = (0..65_537).map(|id| id.to_string()).collect::<Vec<_>>();
    let contents = |len| {
        format!(
            "[fam.skills]\naim_at_target=[{}]",
            ids.get(..len).unwrap().join(",")
        )
    };
    assert!(load("companions_ui", FILE, &contents(65_536)).is_ok());
    assert!(load("companions_ui", FILE, &contents(65_537)).is_err());
}

#[test]
fn english_strings_match_their_declared_arguments() {
    let mut ids = BTreeSet::new();
    for binding in FAMILIAR_STRINGS {
        let descriptor = binding.descriptor;
        assert!(ids.insert(descriptor.id), "{}", descriptor.id);
        cs_formats::strings::format::validate(binding.default_english).unwrap();
        let mut arguments = BTreeSet::new();
        cs_formats::strings::format::Formatter::new("en").format(binding.default_english, |name| {
            arguments.insert(name.to_owned());
            None
        });
        assert_eq!(
            arguments,
            descriptor
                .placeholders
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            "{}",
            descriptor.id
        );
    }
}

#[test]
fn q_976_lines_texts_and_stance_lines_take_string_or_coloured_record() {
    for contents in [
        "[fam.lines]\nhp_lost='test.lost'",
        "[fam.lines]\nhp_lost={text='test.lost',enabled=false,colour=4294901760}",
        "[fam.texts]\nnone='test.none'",
        "[fam.texts]\nnone={text='test.none',colour=4278255360}",
        "[fam.stance_lines]\nassist='test.stance'",
        "[fam.stance_lines]\nassist={text='test.stance',colour=4278190335}",
    ] {
        assert!(load("companions_ui", FILE, contents).is_ok(), "{contents}");
    }
    for contents in [
        "[fam.lines]\nhp_lost={colour=4294967296}",
        "[fam.texts]\nnone={colour=-1}",
        "[fam.stance_lines]\nassist={text='test.stance',tint=1}",
    ] {
        assert!(load("companions_ui", FILE, contents).is_err(), "{contents}");
    }
}
