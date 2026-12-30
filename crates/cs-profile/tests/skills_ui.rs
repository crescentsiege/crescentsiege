//! SKC-090, SKC-100 and SKC-101 profile acceptance.

#![allow(clippy::unwrap_used)]

use cs_formats::strings::{self, Catalog};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile, ProfileValue,
    engine::{
        self,
        hud::TextEffect,
        skills_ui::{
            self, Affects, AimFollow, AimMarkerEffect, AimRetrigger, Check, CooldownShape, HotkeyPolicy,
            Options, Rows, Settings, SkillString, SlotTooltip, Window,
        },
    },
    rules::{RuleDefault, RuleType, engine_rule, engine_rules},
};

const ENGLISH: &str = "strings/en/skills.toml";
const OFFER: &str = "skills.class.offer='Change class?'";

fn load(source: &MemorySource) -> Result<Profile, cs_profile::LoadError> {
    Profile::load(
        source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

fn skill_source(values: &str) -> MemorySource {
    MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='test-skills'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
        )
        .with(skills_ui::FILE, values)
}

#[test]
fn skc_100_defaults_and_typed_overrides() {
    let profile = load(&skill_source("").with(ENGLISH, OFFER)).unwrap();
    let settings = Settings::from_profile(&profile);
    let options = Options::from_profile(&profile);
    let rows = Rows::from_profile(&profile);
    assert_eq!(settings, Settings::default());
    assert_eq!(
        (settings.slots, settings.pages, settings.cooldown_segments),
        (6, 0, 6)
    );
    assert!(settings.predict && settings.cooldown_clockwise && settings.buffs_item_icon);
    // SKC-013 (Q-2048): (40, 40, 40) at alpha 160, blended over the icon.
    assert_eq!(settings.disabled_colour, 0xa028_2828);
    assert_eq!(settings.cooldown_colour, 0x8cf4_6161);
    assert_eq!(settings.npc_cast_action, "cast_start");
    assert_eq!(settings.npc_release_action, "cast_release");
    assert_eq!(options.reset_hotkeys, HotkeyPolicy::Validate);
    assert_eq!(options.class_change_hotkeys, HotkeyPolicy::Validate);
    assert_eq!(options.blink_pages, None);
    assert_eq!(options.aim_marker_effect, None);
    // SKC-044, INP-066 (Q-2395 to Q-2397): today's aiming by default.
    assert!(options.aim_marker_effects.is_empty());
    assert_eq!(options.aim_retrigger, AimRetrigger::Cancel);
    // INP-066 (Q-2580): the point is picked every frame by default.
    assert_eq!(options.aim_follow, AimFollow::Frame);
    assert_eq!(skills_ui::aim_follow(&profile), AimFollow::Frame);
    assert!(!settings.aim_ordinary_press);
    // INP-066 (Q-2564): the cast of a ground skill keeps the target by default.
    assert!(!settings.aim_cast_clears_target);
    // SKC-043 (Q-2563): a ground cast tests its sight by default.
    assert!(settings.sight_ground);
    assert_eq!(options.slot_area_kind, None);
    assert_eq!(options.count_effect, TextEffect::Drop);
    assert_eq!(options.cooldown_shape, CooldownShape::Fan);
    assert_eq!(options.unknown_icon, None);
    assert!(options.blocked_by.is_empty());
    assert_eq!(
        rows.check_order,
        [
            Check::Dead,
            Check::Busy,
            Check::State,
            Check::Cooldown,
            Check::Zone,
            Check::Form,
            Check::Known,
            Check::Mp,
            Check::Hp,
            Check::Weapon,
            Check::Item,
            Check::Target,
            Check::Range,
            Check::Sight,
            Check::Repeat,
            Check::Rule("main".into())
        ]
    );
    assert_eq!(rows.sight_affects.len(), 9);
    assert!(rows.sight_affects.contains(&Affects::Owner));
    assert!(!rows.sight_affects.contains(&Affects::SelfOnly));
    for window in [Window::Skills, Window::ClassChange, Window::Hotkeys] {
        let bindings = window.bindings(&profile);
        assert!(bindings.ids.is_empty());
        assert_eq!(bindings.search, Some(vec!["root".into()]));
    }

    let profile = load(&skill_source(r#"
        sight_short = 5.0
        sight_ground = false
        aim_ring_shrink = 10
        request_timeout = 0.5
        landing_wait = 5
        stretch_min = 5
        check_order = ["mp", "rule.before", "rule", "rule.after"]
        sight_affects = ["self", "friends_other", "owner"]
        queue_classes = [65535]
        release_sounds = [{ weapon_kinds = [1], sound = 4294967295 }]
        class_change_effects = [{ nation = 0, effect = 7 }]
        reset_hotkeys = "clear"
        messages.no_mp = { colour = 0xff336699, string = "skills.messages.mp", silent = true, by_class = [{ classes = [1], string = "skills.messages.special" }] }
        window = { slots = 32, pages = 64, blink_pages = [1, 15], unknown_icon = "ui/test.ktx2", disabled_colour = 4294967295, show = [{ classes = [3], controls = ["banner"] }] }
        tooltip.lines = [{ control = "tip_1", source = "mp_cost", string = "skills.tip.mp", zero_string = "skills.tip.zero" }]
        tooltip.weapon_texts = [{ kinds = [3], any = false, string = "skills.tip.weapon" }]
        hotkeys.mouse_alpha = 0
        hotkeys.count_effect = "drop"
        hotkeys.mouse_frames = ["ui/test.ktx2"]
        hotkeys.window = { ids = { page = "label" }, search = [], start_layout = 3, page_down = "down" }
        hotkeys.cooldown = { segments = 64, flash_alpha = 1, shape = "square", ready_sound = 4294967295, flash_frames = ["ui/test.ktx2"] }
        aim.marker_effect = 17
        aim.marker_effects = [{ nation = 2, effect = 4294967295 }, { nation = 255, effect = 0 }]
        aim.retrigger = "restart"
        aim.follow = "cursor"
        aim.ordinary_press = true
        aim.cast_clears_target = true
    "#).with(ENGLISH, OFFER).with("ui/test.ktx2", Vec::<u8>::new())).unwrap();
    let options = Options::from_profile(&profile);
    let settings = Settings::from_profile(&profile);
    let rows = Rows::from_profile(&profile);
    assert_eq!(options.aim_marker_effect, Some(17));
    assert_eq!(
        options.aim_marker_effects,
        [
            AimMarkerEffect {
                nation: 2,
                effect: u32::MAX
            },
            AimMarkerEffect {
                nation: 255,
                effect: 0
            }
        ]
    );
    assert_eq!(options.aim_retrigger, AimRetrigger::Restart);
    assert_eq!(AimRetrigger::Restart.name(), "restart");
    assert_eq!(options.aim_follow, AimFollow::Cursor);
    assert_eq!(skills_ui::aim_follow(&profile), AimFollow::Cursor);
    assert_eq!(AimFollow::Cursor.name(), "cursor");
    assert!(settings.aim_ordinary_press);
    assert!(!settings.sight_ground);
    assert!(settings.aim_cast_clears_target);
    assert_eq!(options.ready_sound, Some(u32::MAX));
    assert_eq!(options.blink_pages, Some(vec![1, 15]));
    assert_eq!(options.count_effect, TextEffect::Drop);
    assert_eq!(options.cooldown_shape, CooldownShape::Square);
    assert_eq!(options.reset_hotkeys, HotkeyPolicy::Clear);
    assert_eq!(options.queue_classes, [u16::MAX]);
    assert_eq!(options.unknown_icon.as_deref(), Some("ui/test.ktx2"));
    assert_eq!(options.mouse_frames, ["ui/test.ktx2"]);
    assert_eq!(options.flash_frames, ["ui/test.ktx2"]);
    assert_eq!(
        (
            settings.slots,
            settings.pages,
            settings.cooldown_segments,
            settings.start_layout
        ),
        (32, 64, 64, 3)
    );
    assert!((settings.request_timeout - 0.5).abs() < f32::EPSILON);
    assert!((settings.aim_ring_shrink - 10.0).abs() < f32::EPSILON);
    assert_eq!(settings.disabled_colour, u32::MAX, "an explicit colour overrides");
    assert_eq!(
        rows.check_order,
        [
            Check::Mp,
            Check::Rule("before".into()),
            Check::Rule("main".into()),
            Check::Rule("after".into())
        ]
    );
    assert_eq!(
        rows.sight_affects,
        [Affects::SelfOnly, Affects::FriendsOther, Affects::Owner]
    );
    assert_eq!(
        rows.tooltip_lines.first().unwrap().zero_string.as_deref(),
        Some("skills.tip.zero")
    );
    assert_eq!(rows.release_sounds.first().unwrap().sound, u32::MAX);
    assert_eq!(rows.class_change_effects.first().unwrap().effect, 7);
    assert_eq!(Window::Hotkeys.bindings(&profile).id("PAGE"), "label");
    assert_eq!(Window::Hotkeys.bindings(&profile).search, Some(vec![]));
    let message = SkillString::NoMp.message(&profile).unwrap();
    assert!(message.silent);
    assert_eq!(message.colour, Some(0xff33_6699));
    assert_eq!(
        message.by_class.first().unwrap().string,
        "skills.messages.special"
    );
}

#[test]
fn skc_100_rejects_out_of_range_and_mistyped_values() {
    for (key, value) in [
        ("window.slots", "0"),
        ("window.slots", "33"),
        ("window.pages", "65"),
        ("window.blink_pages", "[0]"),
        ("window.blink_pages", "[16]"),
        ("window.cooldown_pie", "1"),
        ("window.slot_area_kind", "65536"),
        ("window.unknown_icon", "'invalid asset'"),
        ("window.disabled_colour", "4294967296"),
        ("window.ids", "{next='a', NEXT='b'}"),
        ("class_window.search", "[' ']"),
        ("hotkeys.window.ids", "{next=1}"),
        ("hotkeys.window.start_layout", "4"),
        ("hotkeys.window.page_up", "' '"),
        ("hotkeys.cooldown.segments", "0"),
        ("hotkeys.cooldown.segments", "65"),
        ("hotkeys.cooldown.shape", "'triangle'"),
        ("hotkeys.cooldown.flash_frame_time", "-1"),
        ("hotkeys.cooldown.flash_alpha", "1.01"),
        ("hotkeys.cooldown.ready_sound", "-1"),
        ("hotkeys.count_effect", "'glow'"),
        ("hotkeys.mouse_frame_time", "inf"),
        ("hotkeys.mouse_alpha", "-0.1"),
        ("aim.marker_effect", "-1"),
        ("aim.marker_effects", "[{nation=256,effect=1}]"),
        ("aim.marker_effects", "[{nation=1,effect=-1}]"),
        ("aim.marker_effects", "[{nation=1}]"),
        ("aim.retrigger", "'again'"),
        ("aim.retrigger", "true"),
        ("aim.follow", "'mouse'"),
        ("aim.follow", "true"),
        ("aim.ordinary_press", "'true'"),
        ("aim.cast_clears_target", "1"),
        ("aim_ring_shrink", "11"),
        ("sight_short", "5.1"),
        ("sight_ground", "'false'"),
        ("sight_ground", "0"),
        ("sight_affects", "['all']"),
        ("sight_ignore_zones", "[65536]"),
        ("request_timeout", "0.49"),
        ("request_timeout", "10.01"),
        ("stretch_min", "5.01"),
        ("landing_wait", "nan"),
        ("queue_classes", "[-1]"),
        ("predict", "'true'"),
        ("npc_cast_action", "'wrong path'"),
        ("stunned_action", "true"),
        ("check_order", "['unknown']"),
        ("check_order", "['rule.']"),
        ("check_order", "['rule.two.words']"),
        ("reset_hotkeys", "'delete'"),
        ("class_change_hotkeys", "'reset'"),
        ("tooltip.lines", "[{control='a',source='unknown'}]"),
        ("messages.dead", "{string='bad id'}"),
        ("release_sounds", "[{weapon_kinds=[1],sound=-1}]"),
        ("class_change_effects", "[{nation=256,effect=0}]"),
    ] {
        check_invalid(key, value);
    }
    for (key, value, max) in [
        ("window.blocked_by", "'trade'", 16),
        ("window.closes", "'inventory'", 16),
        ("window.show", "{classes=[],controls=[]}", 64),
        ("tooltip.lines", "{control='tip_0',source='description'}", 8),
        (
            "tooltip.weapon_texts",
            "{kinds=[],any=true,string='skills.weapon'}",
            32,
        ),
        (
            "messages.dead.by_class",
            "{classes=[],string='skills.failure'}",
            16,
        ),
        ("sight_ignore_zones", "1", 64),
        ("queue_classes", "1", 64),
        ("release_sounds", "{weapon_kinds=[],sound=0}", 16),
        ("class_change_effects", "{nation=0,effect=0}", 8),
        ("aim.marker_effects", "{nation=1,effect=1}", 16),
        ("hotkeys.mouse_frames", "'ui/test.ktx2'", 32),
        ("hotkeys.cooldown.flash_frames", "'ui/test.ktx2'", 32),
    ] {
        let items = std::iter::repeat_n(value, max + 1).collect::<Vec<_>>().join(",");
        check_invalid(key, &format!("[{items}]"));
    }
}

// SKC-032 (Q-2022): `hotkeys.slot_tooltip` defaults to `none` and `.slot_tooltip_colour` to 0xFF8080FF; both
// take a set value and refuse an unknown name or a colour above u32.
#[test]
fn skc_032_q2022_slot_tooltip_keys_default_override_and_refuse() {
    let defaults = load(&skill_source("").with(ENGLISH, OFFER)).unwrap();
    assert_eq!(Options::from_profile(&defaults).slot_tooltip, SlotTooltip::None);
    assert_eq!(Settings::from_profile(&defaults).slot_tooltip_colour, 0xff80_80ff);
    let set = load(
        &skill_source("hotkeys.slot_tooltip = 'name_description'\nhotkeys.slot_tooltip_colour = 0x11223344")
            .with(ENGLISH, OFFER),
    )
    .unwrap();
    assert_eq!(
        Options::from_profile(&set).slot_tooltip,
        SlotTooltip::NameDescription
    );
    assert_eq!(Settings::from_profile(&set).slot_tooltip_colour, 0x1122_3344);
    assert_eq!(SlotTooltip::NameDescription.name(), "name_description");
    for (key, value) in [
        ("hotkeys.slot_tooltip", "'name'"),
        ("hotkeys.slot_tooltip", "true"),
        ("hotkeys.slot_tooltip_colour", "4294967296"),
        ("hotkeys.slot_tooltip_colour", "-1"),
    ] {
        check_invalid(key, value);
    }
}

fn check_invalid(key: &str, value: &str) {
    let error = load(&skill_source(&format!("{key} = {value}")).with(ENGLISH, OFFER)).unwrap_err();
    assert!(
        error.problems.iter().any(|problem| {
            problem.file == skills_ui::FILE
                && problem
                    .key
                    .as_deref()
                    .is_some_and(|found| found.contains(key.strip_suffix(".by_class").unwrap_or(key)))
        }),
        "{key}: {error}"
    );
}

#[test]
fn skc_090_requires_the_offer_in_the_default_language() {
    let source = skill_source("").with("strings/fr-ca/skills.toml", OFFER);
    let error = load(&source).unwrap_err();
    assert!(error.problems.iter().any(|problem| {
        problem.file == "strings/en/skills.csstr" && problem.key.as_deref() == Some("skills.class.offer")
    }));
    let required: Vec<_> = SkillString::ALL
        .iter()
        .filter(|id| !id.descriptor().optional)
        .collect();
    assert_eq!(required, [&SkillString::ClassOffer]);
    assert_eq!(
        SkillString::TooltipDrag.descriptor().placeholders,
        ["name", "description"]
    );
    assert_eq!(
        SkillString::ResetPriceChanged.descriptor().placeholders,
        ["price"]
    );
    assert_eq!(SkillString::NoMp.descriptor().placeholders, ["name"]);

    let source = source
        .with(
            MANIFEST_ID,
            "name='test-skills'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills','strings']",
        )
        .with("profile/strings.toml", "default_language='fr-CA'");
    let profile = load(&source).unwrap();
    let mut catalog = Catalog::new("fr-ca").unwrap();
    let compiled =
        strings::write(&strings::parse_source("fr-ca", "skills", OFFER.as_bytes()).unwrap()).unwrap();
    catalog
        .insert("strings/fr-ca/skills.csstr", compiled.clone())
        .unwrap();
    assert!(
        SkillString::ClassOffer
            .resolve(&profile, &catalog, "en")
            .is_some()
    );
    assert!(SkillString::Using.resolve(&profile, &catalog, "en").is_none());
    load(&source.with("strings/fr-ca/skills.csstr", compiled)).unwrap();

    let previous = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='legacy'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['aim']",
        )
        .with("profile/aim.toml", "marker_effect=22");
    let profile = load(&previous).unwrap();
    assert_eq!(Options::from_profile(&profile).aim_marker_effect, Some(22));
    assert_eq!(
        profile.get("skills.window.unknown_icon"),
        Some(&ProfileValue::Unset)
    );

    // Before SKC-090 (profile API 1.7) the server settings alone could supply this file. Profiles of that age
    // are now refused by version, and every loadable profile needs the offer.
    let shared_skills = skill_source("range_margin = 0.5").with(
        MANIFEST_ID,
        "name='shared-skills'\nversion='1.0.0'\nprofile_api='1.6'\n[parts]\nvalues=['skills']",
    );
    let error = load(&shared_skills).unwrap_err().to_string();
    assert!(
        error.contains(&format!(
            "loads only {}.x profiles",
            cs_profile::PROFILE_API.major
        )),
        "{error}"
    );
    let profile = load(&shared_skills.with("strings/en/skills.toml", OFFER).with(
        MANIFEST_ID,
        "name='shared-skills'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
    ))
    .unwrap();
    assert_eq!(
        profile.get("skills.range_margin"),
        Some(&ProfileValue::Float(0.5))
    );
}

#[test]
fn skc_101_registers_client_rules_and_builtin_fallbacks() {
    for name in ["skill_tooltip", "skill_client_check"] {
        assert_eq!(engine_rules().iter().filter(|rule| rule.name == name).count(), 1);
    }
    let tooltip = engine_rule("skill_tooltip").unwrap();
    assert!(tooltip.client_side);
    assert_eq!(
        tooltip
            .inputs
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["character", "skill"]
    );
    assert!(matches!(
        tooltip.outputs.first().unwrap().ty,
        RuleType::List { max_items: 8, .. }
    ));
    assert!(
        matches!(tooltip.default.get("lines"), Some(RuleDefault::EngineComputed { fallback }) if **fallback == RuleDefault::EmptyList)
    );

    let check = engine_rule("skill_client_check").unwrap();
    assert!(check.client_side);
    assert_eq!(
        check
            .inputs
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["character", "skill", "target", "point", "stage"]
    );
    let result = check.outputs.first().unwrap();
    assert_eq!(result.name, "result");
    let RuleType::Record { fields } = &result.ty else {
        panic!("client check returns a record");
    };
    assert_eq!(
        fields.iter().map(|field| field.name.as_str()).collect::<Vec<_>>(),
        ["kind", "text", "colour"]
    );
    assert_eq!(
        check.default.get("result"),
        Some(&RuleDefault::Kind { value: "ok".into() })
    );
}
