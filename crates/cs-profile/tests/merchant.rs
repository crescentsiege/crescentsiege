//! Merchant and item-extras declarations through the normal profile and table loaders.

#![allow(clippy::unwrap_used)]

use cs_formats::table::{NoResolver, RowInput, SourceOptions, TableBuilder, Value, compile_with_schema};
use cs_pack_core::Role;
use cs_profile::{
    MANIFEST_ID, MAX_FILE_BYTES, MemorySource, Profile, ProfileValue,
    engine::{
        engine_tables,
        items_ui::{ItemExtraString, MerchantString, builtin_english},
        merchant_tables::*,
        npcs::table_role,
        profile_schema,
    },
};

fn load(group: &str, file: &str, contents: &str) -> Result<Profile, cs_profile::LoadError> {
    let source =
        MemorySource::new()
            .with(
                MANIFEST_ID,
                format!(
                    "name='merchant-test'\nversion='1.0.0'\nprofile_api='1.18'\n[parts]\nvalues=['{group}']",
                ),
            )
            .with(file, contents);
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
}

#[test]
fn profile_files_load_in_their_declared_groups() {
    for (group, file, contents, key, value) in [
        (
            "stalls",
            "profile/stalls.toml",
            "[stall]\nplaces=3",
            "stall.places",
            3.into(),
        ),
        (
            "item_extras",
            "profile/item_extras.toml",
            "[char_seal]\nseal_items=[8]",
            "char_seal.seal_items",
            vec![8].into(),
        ),
        (
            "stalls_world",
            "profile/world/stalls.toml",
            "[stall]\nspacing=2.0",
            "stall.spacing",
            2.0.into(),
        ),
        (
            "stalls_ui",
            "profile/ui/stalls.toml",
            "[mch.stall]\nprice_digits=5",
            "mch.stall.price_digits",
            5.into(),
        ),
        (
            "item_extras_world",
            "profile/world/item_extras.toml",
            "[fortune]\nper_day=2",
            "fortune.per_day",
            2.into(),
        ),
        (
            "item_extras_ui",
            "profile/ui/item_extras.toml",
            "[ixc.seal]\nslot_format='test.slot'",
            "ixc.seal.slot_format",
            "test.slot".into(),
        ),
    ] {
        let profile = load(group, file, contents).unwrap();
        assert_eq!(profile.get(key), Some(&value));
        assert_eq!(profile.origin(key), Some(&cs_profile::Origin::File(file.into())));
    }
}

#[test]
fn stalls_keys_require_their_declared_file() {
    assert!(load("stalls", "profile/stalls.toml", "[stall]\nspacing=2.0").is_err());
    assert!(load("stalls_world", "profile/world/stalls.toml", "[stall]\nplaces=3",).is_err());
}

#[test]
fn item_extras_keys_require_their_declared_file() {
    assert!(load("item_extras", "profile/item_extras.toml", "[fortune]\nper_day=2").is_err());
    assert!(
        load(
            "item_extras_world",
            "profile/world/item_extras.toml",
            "[fortune]\nenabled=true",
        )
        .is_err()
    );
}

#[test]
fn profile_u64_values_use_nonnegative_toml_integers() {
    for (group, section, key) in [
        ("stalls", "mall", "balance_max"),
        ("stalls", "mall", "play_daily_max"),
        ("item_extras", "char_seal", "cost"),
    ] {
        let world_group = format!("{group}_world");
        let file = format!("profile/world/{group}.toml");
        let contents = |value| format!("[{section}]\n{key}={value}");
        let name = format!("{section}.{key}");
        let profile = load(&world_group, &file, &contents("9223372036854775807")).unwrap();
        assert_eq!(profile.get(&name), Some(&ProfileValue::Int(i64::MAX)));

        let error = load(&world_group, &file, &contents("-1")).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains(&name)
                && message.contains("-1 is out of range: must be 0 to 9223372036854775807"),
            "{message}"
        );
        assert!(load(&world_group, &file, &contents("9223372036854775808")).is_err());
        assert!(load(&world_group, &file, &contents("1.0")).is_err());
    }
}

#[test]
fn dynamic_bindings_preserve_suppression_and_empty_roles() {
    let profile = load(
        "stalls_ui",
        "profile/ui/stalls.toml",
        r#"
[mch.windows.custom_board]
search = []
[mch.windows.custom_board.ids]
"panel/Canonical" = ""
[mch.cells.custom_board]
board = []
"#,
    )
    .unwrap();
    assert!(matches!(
        profile.get("mch.windows"),
        Some(ProfileValue::Record(windows))
            if matches!(windows.get("custom_board"), Some(ProfileValue::Record(window))
                if matches!(window.get("ids"), Some(ProfileValue::Record(ids))
                    if ids.get("panel/Canonical") == Some(&"".into())))
    ));
    assert!(matches!(
        profile.get("mch.cells"),
        Some(ProfileValue::Record(windows))
            if matches!(windows.get("custom_board"), Some(ProfileValue::Record(window))
                if window.get("board") == Some(&ProfileValue::List(Vec::new())))
    ));
}

#[test]
fn value_files_reject_invalid_and_oversized_input() {
    for contents in [
        "[mch.stall]\nprice_digits=20".to_owned(),
        "[mch.stall]\nstyles=[".to_owned(),
        " ".repeat(MAX_FILE_BYTES + 1),
    ] {
        assert!(
            load("stalls_ui", "profile/ui/stalls.toml", &contents).is_err(),
            "{:.64}",
            contents
        );
    }
    assert!(load("stalls_ui", "profile/ui/stalls.toml", "[stall]\nplaces=3").is_err());
    assert!(
        load(
            "item_extras_ui",
            "profile/ui/item_extras.toml",
            "[ixc.seal]\nintro_text='test.intro'"
        )
        .is_err()
    );
}

#[test]
fn table_fixtures_compile_with_expected_roles_and_bounds() {
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    for (name, role, source, rows) in [
        (
            MALL_OFFERS,
            Role::Server,
            include_str!("fixtures/complete-profile/tables/mall_offers.toml"),
            0,
        ),
        (
            PREVIEW_ITEMS,
            Role::Client,
            include_str!("fixtures/complete-profile/tables/preview_items.toml"),
            1,
        ),
        (
            FORTUNES,
            Role::Both,
            include_str!("fixtures/complete-profile/tables/fortunes.toml"),
            1,
        ),
        (
            FORTUNE_WEIGHTS,
            Role::Server,
            include_str!("fixtures/complete-profile/tables/fortune_weights.toml"),
            1,
        ),
        (
            FORTUNE_CARDS,
            Role::Client,
            include_str!("fixtures/complete-profile/tables/fortune_cards.toml"),
            1,
        ),
    ] {
        assert_eq!(table_role(name), Some(role));
        let schema = profile.tables().schema(name).unwrap();
        let mut data = compile_with_schema(
            schema,
            &format!("tables/{name}.toml"),
            source.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes;
        let table = profile.tables().open(name, &data).unwrap();
        assert_eq!(table.len(), rows);
        data.pop();
        assert!(profile.tables().open(name, &data).is_err());
        if name == FORTUNES {
            assert_eq!(table.get(1_u32).unwrap().get("stars"), Some(Value::UInt(1)));
            assert!(validate_references(name, name, &table, |_, _| Some(None)).is_err());
        }
    }
}

#[test]
fn string_descriptors_keep_the_specified_format_arguments() {
    let sold = MerchantString::StallSold.descriptor();
    assert!(sold.optional);
    assert_eq!(
        sold.placeholders,
        ["hour", "minute", "buyer", "item", "count", "price", "received"]
    );
    let page = ItemExtraString::PreviewPage.descriptor();
    assert_eq!(page.placeholders, ["page", "pages"]);
    assert_eq!(builtin_english(page.id), Some("{page}/{pages}"));
    assert!(!ItemExtraString::SealSlot.descriptor().optional);
}

#[test]
fn mall_offer_row_limit_is_enforced_on_open() {
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    let mut builder = TableBuilder::new(profile.tables().schema(MALL_OFFERS).unwrap());
    for id in 0..=1024_u32 {
        builder.push_row(
            RowInput::new(())
                .with("id", id)
                .with("item", 1_u32)
                .with("price", 1_u64)
                .with("page", 0_u8)
                .with("place", 0_u8),
        );
    }
    let data = builder.finish(&NoResolver).unwrap();
    let error = profile.tables().open(MALL_OFFERS, data.bytes()).unwrap_err();
    assert!(error.to_string().contains("at most 1024 rows"));
}

#[test]
fn profile_checks_unique_ids_and_refused_window_selectors() {
    let file = "profile/ui/stalls.toml";
    for (text, diagnostic) in [
        (
            "[[mch.stall.styles]]
style=1
[[mch.stall.styles]]
style=1",
            "duplicate style ID",
        ),
        (
            "[[mch.stall.refused_windows]]
text='test.notice'",
            "expected a window or an action",
        ),
    ] {
        assert!(
            load("stalls_ui", file, text)
                .unwrap_err()
                .to_string()
                .contains(diagnostic)
        );
    }
}

// 2J (Q-1620): in `mch.stall.refusals`, `.add_failures` and `.browse_failures`, `text` is a string ID
// or `""`.
#[test]
fn q1620_stall_list_texts_are_string_ids_or_empty() {
    let file = "profile/ui/stalls.toml";
    let profile = load(
        "stalls_ui",
        file,
        "[mch.stall]
refusals = [{when='true',text=''}]
add_failures = [{text=''}]
browse_failures = [{code='busy',text='',box=true},{text='test.refused'}]",
    )
    .unwrap();
    let ProfileValue::List(rows) = profile.get("mch.stall.browse_failures").unwrap() else {
        panic!("browse_failures should be a list");
    };
    let ProfileValue::Record(row) = &rows[0] else {
        panic!("a browse_failures row should be a record");
    };
    assert_eq!(row.get("text"), Some(&ProfileValue::Str(String::new())));
    for list in ["refusals", "add_failures", "browse_failures"] {
        let when = if list == "refusals" { "when='true'," } else { "" };
        let error = load(
            "stalls_ui",
            file,
            &format!("[mch.stall]\n{list} = [{{{when}text='Not an ID'}}]"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(&format!("mch.stall.{list}")), "{error}");
    }
}

#[test]
fn ixc_025_preview_light_attenuation_must_be_positive() {
    // Q-1029: `attenuation` is REN-022's constant term a0, so it must be above zero.
    let light = |attenuation: &str| {
        format!(
            "[ixc.preview.light]\nposition=[0.0,2.0,10.0]\ncolour=4294967295\nattenuation={attenuation}\nrange=100.0"
        )
    };
    assert!(load("item_extras_ui", "profile/ui/item_extras.toml", &light("0.5")).is_ok());
    for refused in ["0.0", "-1.0"] {
        assert!(
            load("item_extras_ui", "profile/ui/item_extras.toml", &light(refused)).is_err(),
            "{refused}"
        );
    }
}

#[test]
fn ixc_080_item_extras_ui_keys_default_and_enforce_their_ranges() {
    const FILE: &str = "profile/ui/item_extras.toml";
    let profile = load("item_extras_ui", FILE, "").unwrap();
    for (key, value) in [
        ("ixc.form.empty_groups", false),
        ("ixc.seal.code_cancellable", true),
        ("ixc.seal.tooltip.replace", false),
        ("ixc.fortune.escape", true),
    ] {
        assert_eq!(profile.bool(key), Some(value), "{key}");
    }
    for (key, value) in [
        ("ixc.form.group_colour", 0xffff_ffff),
        ("ixc.form.group_colour_low", 0xff80_8080),
        ("ixc.form.row_colour", 0xffff_ffff),
        ("ixc.form.focus_colour", 0xffff_ff00),
        ("ixc.form.focus_margin", 2),
        ("ixc.seal.code_max", 32),
        ("ixc.seal.ok_colour", 0xffff_ffff),
        ("ixc.seal.error_colour", 0xffff_0000),
        ("ixc.fortune.pick_offset", 20),
    ] {
        assert_eq!(profile.int(key), Some(value), "{key}");
    }
    for (key, value) in [
        ("ixc.preview.start_angle", 0.0),
        ("ixc.preview.turn_speed", 90.0),
        ("ixc.preview.height", 2.0),
        ("ixc.showcase.fade_in", 0.5),
        ("ixc.showcase.hold", 3.0),
        ("ixc.showcase.fade_out", 0.5),
        ("ixc.seal.info_interval", 1.0),
        ("ixc.fortune.rate", 1.0),
        ("ixc.fortune.cycle", 0.0),
        ("ixc.fortune.final_hold", 0.4),
    ] {
        assert_eq!(profile.float(key), Some(value), "{key}");
    }
    for (key, value) in [
        ("ixc.form.group_text", "ixc.form.group"),
        ("ixc.form.in_form_text", "ixc.form.in_form"),
        ("ixc.form.level_text", "ixc.form.too_low"),
        ("ixc.form.confirm", "ixc.form.confirm_text"),
        ("ixc.preview.page_format", "ixc.preview.page"),
        ("ixc.seal.intro", "ixc.seal.intro_text"),
        ("ixc.seal.money_format", "ixc.seal.money"),
        ("ixc.seal.confirm_seal", "ixc.seal.confirm_seal_text"),
        ("ixc.seal.confirm_unseal", "ixc.seal.confirm_unseal_text"),
        ("ixc.seal.slot_format", "ixc.seal.slot"),
        ("ixc.seal.slot_empty", "ixc.seal.empty"),
        ("ixc.seal.code_missing", "ixc.seal.text.code_missing"),
        ("ixc.seal.no_slot", "ixc.seal.text.no_slot"),
        ("ixc.seal.sealed", "ixc.seal.text.sealed"),
        ("ixc.seal.released", "ixc.seal.text.released"),
        ("ixc.seal.seal_failed", "ixc.seal.text.seal_failed"),
        ("ixc.seal.release_failed", "ixc.seal.text.release_failed"),
        ("ixc.seal.info_failed", "ixc.seal.text.info_failed"),
        ("ixc.seal.progress_format", "{:.0}"),
        ("ixc.fortune.greeting", "ixc.fortune.greeting_text"),
    ] {
        assert_eq!(profile.str(key), Some(value), "{key}");
    }
    for key in [
        "ixc.preview.tab_layout",
        "ixc.preview.tab_marker",
        "ixc.preview.store_action",
        "ixc.seal.sound",
        "ixc.fortune.final",
    ] {
        assert!(
            profile.str(key).is_none() && profile.get(key).is_none_or(|value| *value == ProfileValue::Unset),
            "{key}"
        );
    }
    for key in [
        "ixc.preview.subtab_label_controls",
        "ixc.seal.refused_states",
        "ixc.seal.info.strings",
        "ixc.seal.info.page_labels",
        "ixc.fortune.loops",
        "ixc.fortune.fade_strings.pick",
    ] {
        assert_eq!(profile.list(key).map(<[_]>::len), Some(0), "{key}");
    }
    assert_eq!(
        profile.list("ixc.showcase.name_controls"),
        Some(&[ProfileValue::from("str_text")][..])
    );
    assert_eq!(profile.list("ixc.seal.tooltip.rows").map(<[_]>::len), Some(2));
    let tabs = profile.list("ixc.preview.tabs").unwrap();
    assert_eq!(tabs.len(), 1);
    let light = cs_profile::engine::merchant_profile::preview_light(&profile).unwrap();
    assert_eq!(
        (light.position, light.colour, light.attenuation, light.range),
        ([0.0, 2.0, 10.0], 0xffff_ffff, 1.0, 100.0)
    );
    assert!(matches!(
        profile.get("ixc.fortune.light"),
        Some(ProfileValue::Record(fields))
            if fields.get("base") == Some(&ProfileValue::Float(0.05))
                && fields.get("amplitude") == Some(&ProfileValue::Float(0.05))
                && fields.get("speed") == Some(&ProfileValue::Float(0.2))
    ));

    // Inclusive range ends load; one step beyond is refused.
    for (table, key, inside, outside) in [
        ("ixc.form", "focus_margin", "-16", "17"),
        ("ixc.form", "focus_margin", "16", "-17"),
        ("ixc.preview", "start_angle", "-360.0", "360.5"),
        ("ixc.preview", "turn_speed", "720.0", "720.5"),
        ("ixc.preview", "height", "0.1", "0.05"),
        ("ixc.preview", "height", "10.0", "10.5"),
        ("ixc.showcase", "fade_in", "30.0", "30.5"),
        ("ixc.seal", "code_max", "1", "0"),
        ("ixc.seal", "code_max", "32", "33"),
        ("ixc.seal", "info_interval", "60.0", "60.5"),
        ("ixc.fortune", "rate", "0.05", "0.04"),
        ("ixc.fortune", "rate", "20.0", "20.5"),
        ("ixc.fortune", "pick_offset", "-100", "-101"),
        ("ixc.fortune", "cycle", "1000.0", "1000.5"),
        ("ixc.fortune", "final_hold", "1.0", "1.1"),
    ] {
        let value = |value| format!("[{table}]\n{key} = {value}\n");
        assert!(
            load("item_extras_ui", FILE, &value(inside)).is_ok(),
            "{key} = {inside}"
        );
        assert!(
            load("item_extras_ui", FILE, &value(outside)).is_err(),
            "{key} = {outside}"
        );
    }
    // At most 8 tabs, with distinct IDs.
    let tabs = |ids: &[u8]| {
        let rows: Vec<_> = ids
            .iter()
            .map(|id| format!("{{ tab = {id}, kind = 'item' }}"))
            .collect();
        format!("[ixc.preview]\ntabs = [{}]\n", rows.join(", "))
    };
    assert!(load("item_extras_ui", FILE, &tabs(&[0, 1, 2, 3, 4, 5, 6, 7])).is_ok());
    assert!(load("item_extras_ui", FILE, &tabs(&[0, 1, 2, 3, 4, 5, 6, 7, 7])).is_err());
    assert!(load("item_extras_ui", FILE, &tabs(&[0, 0])).is_err());
}
