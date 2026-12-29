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
            format!("name='familiar-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['{group}']"),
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

#[test]
fn q2246_familiar_bar_start_keys_defaults_and_ranges() {
    let defaults = load("companions_ui", FILE, "").unwrap();
    assert_eq!(defaults.int("fam.bar.start_layout"), Some(0));
    assert_eq!(defaults.get("fam.bar.start_dock"), Some(&ProfileValue::Unset));
    assert_eq!(
        defaults.get("fam.bar.layout_sides"),
        Some(&ProfileValue::List(vec![]))
    );
    assert_eq!(defaults.bool("fam.bar.turn_with_hotkeys"), Some(false));
    let set = load(
        "companions_ui",
        FILE,
        "[fam.bar]\nstart_layout=1\nstart_dock='above'\nlayout_sides=[['left','right'],['above','below']]\nturn_with_hotkeys=true",
    )
    .unwrap();
    assert_eq!(set.int("fam.bar.start_layout"), Some(1));
    assert_eq!(set.str("fam.bar.start_dock"), Some("above"));
    assert_eq!(
        set.get("fam.bar.layout_sides"),
        Some(&ProfileValue::List(vec![
            vec!["left", "right"].into(),
            vec!["above", "below"].into(),
        ]))
    );
    assert_eq!(set.bool("fam.bar.turn_with_hotkeys"), Some(true));
    for side in ["below", "left", "right"] {
        let contents = format!("[fam.bar]\nstart_dock='{side}'");
        assert!(load("companions_ui", FILE, &contents).is_ok(), "{contents}");
    }
    assert!(load("companions_ui", FILE, "[fam.bar]\nlayout_sides=[[]]").is_ok());
    for contents in [
        "[fam.bar]\nstart_layout=2",
        "[fam.bar]\nstart_layout=-1",
        "[fam.bar]\nstart_dock='top'",
        "[fam.bar]\nlayout_sides=[['left'],['right'],['above']]",
        "[fam.bar]\nlayout_sides=[['side']]",
        "[fam.bar]\nlayout_sides=[['left','left']]",
        "[fam.bar]\nlayout_sides=['left']",
        "[fam.bar]\nturn_with_hotkeys=1",
    ] {
        assert!(load("companions_ui", FILE, contents).is_err(), "{contents}");
    }
}

// FAM-032A (Q-2416): `fam.model_area` names no area by default; it takes one area per familiar page, and nothing else.
#[test]
fn fam_032a_q2416_model_area_defaults_parse_and_validate() {
    let defaults = load("companions_ui", FILE, "").unwrap();
    assert_eq!(
        defaults.get("fam.model_area"),
        Some(&ProfileValue::Record(Default::default()))
    );
    for page in familiar_profile::MODEL_PAGES {
        assert_eq!(familiar_profile::model_area(&defaults, page), None, "{page}");
    }
    let set = load(
        "companions_ui",
        FILE,
        "[fam.model_area]\nfamiliar_state='area_pet'\nfamiliar_items='panel/area_pet'",
    )
    .unwrap();
    assert_eq!(
        familiar_profile::model_area(&set, "familiar_state"),
        Some("area_pet")
    );
    assert_eq!(
        familiar_profile::model_area(&set, "familiar_items"),
        Some("panel/area_pet")
    );
    assert_eq!(familiar_profile::model_area(&set, "familiar_skills"), None);
    let one = load(
        "companions_ui",
        FILE,
        "[fam.model_area]\nfamiliar_items='area_pet'",
    )
    .unwrap();
    assert_eq!(familiar_profile::model_area(&one, "familiar_state"), None);
    for contents in [
        "[fam.model_area]\nfamiliar_skills='area_pet'",
        "[fam.model_area]\nfamiliar_state=''",
        "[fam.model_area]\nfamiliar_state='panel//area_pet'",
        "[fam.model_area]\nfamiliar_state=3",
        "[fam]\nmodel_area='area_pet'",
    ] {
        assert!(load("companions_ui", FILE, contents).is_err(), "{contents}");
    }
}

// FAM-032A (Q-2567): `fam.preview` is unset by default, and the familiar pages then take `iwn.preview` as it is; set,
// it takes `iwn.preview`'s keys and checks, with `by_height` (default 0) and `support` (default false) in `light`.
#[test]
fn fam_032a_q2567_preview_defaults_to_iwn_preview_and_loads_its_light_keys() {
    use cs_profile::engine::items_ui::{FamiliarLight, FamiliarPreview, InventoryPreview, PreviewFilter};

    let defaults = load("companions_ui", FILE, "").unwrap();
    assert_eq!(FamiliarPreview::from_profile(&defaults), None);
    let inventory = InventoryPreview::from_profile(&defaults).unwrap();
    let as_inventory = FamiliarPreview::for_familiar(&defaults).unwrap();
    assert_eq!(as_inventory.inventory(), inventory);
    assert_eq!(
        (as_inventory.light.by_height, as_inventory.light.support),
        (0.0, false)
    );

    let complete = load(
        "companions_ui",
        FILE,
        include_str!("fixtures/complete-profile/profile/ui/companions.toml"),
    )
    .unwrap();
    let written = FamiliarPreview {
        fit: 1.25,
        fit_form: 1.25,
        pitch: 11.31,
        turn: 0.0,
        filter: PreviewFilter::Point,
        light: FamiliarLight {
            position: [-2.0, 0.0, 5.0],
            by_height: 2.0,
            colour: 0xFFFF_FFFF,
            attenuation: 0.3,
            range: 100.0,
            support: true,
        },
    };
    assert_eq!(FamiliarPreview::from_profile(&complete), Some(written));
    assert_eq!(FamiliarPreview::for_familiar(&complete), Some(written));
    assert_eq!(
        FamiliarPreview::for_familiar(&complete)
            .unwrap()
            .inventory()
            .light
            .position,
        [-2.0, 0.0, 5.0]
    );

    let table = |light: &str| {
        format!(
            "[fam.preview]\nfit = 1.5\nfit_form = 2\npitch = 8\nturn = 5\n[fam.preview.light]\n\
             position = [1, 2, 3]\ncolour = 0xff112233\nattenuation = 0.25\nrange = 50\n{light}"
        )
    };
    let bare = FamiliarPreview::from_profile(&load("companions_ui", FILE, &table("")).unwrap()).unwrap();
    assert_eq!(
        (bare.filter, bare.light.by_height, bare.light.support),
        (PreviewFilter::Point, 0.0, false)
    );
    assert_eq!(
        [bare.fit, bare.fit_form, bare.pitch, bare.turn],
        [1.5, 2.0, 8.0, 5.0]
    );
    let set = FamiliarPreview::from_profile(
        &load("companions_ui", FILE, &table("by_height = -0.5\nsupport = true")).unwrap(),
    )
    .unwrap();
    assert_eq!((set.light.by_height, set.light.support), (-0.5, true));

    for contents in [
        table("support = 1"),
        table("by_height = 'high'"),
        table("strength = 2"),
        table("").replace("fit = 1.5", "fit = 0"),
        table("").replace("attenuation = 0.25", "attenuation = 0"),
        table("").replace("range = 50\n", "range = -1\n"),
        table("").replace(
            "[fam.preview.light]",
            "filter = 'anisotropic'\n[fam.preview.light]",
        ),
        "[fam.preview]\nfit = 1.5\nfit_form = 2\npitch = 8\nturn = 5".to_owned(),
    ] {
        let error = load("companions_ui", FILE, &contents).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == FILE && problem.key.as_deref() == Some("fam.preview")),
            "{contents}: {error}"
        );
    }
}
