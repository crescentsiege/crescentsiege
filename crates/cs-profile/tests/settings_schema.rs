//! The settings schema's value checks and row metadata (SET-001, SET-005, SET-010 to SET-015, SET-040), through
//! the public `settings_schema` API.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::settings_schema::{Availability, RecordKind, Schema, Scope, SettingType, schema};
use cs_profile::{MANIFEST_ID, MemorySource, Profile};
use toml::Value;

fn settings() -> Schema {
    schema(&Profile::defaults(
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
    ))
}

/// Parses `text` as the TOML value of a key.
fn value(text: &str) -> Value {
    let doc: toml::Table = toml::from_str(&format!("x = {text}")).unwrap();
    doc["x"].clone()
}

fn accepts(settings: &Schema, key: &str, text: &str) -> bool {
    settings[key].ty.accepts(&value(text))
}

#[test]
fn set_040_scope_names_parse_to_the_four_scopes() {
    for (name, scope) in [
        ("realm", Scope::Realm),
        ("account", Scope::Account),
        ("character", Scope::Character),
        ("session", Scope::Session),
    ] {
        assert_eq!(Scope::parse(name), Some(scope), "{name}");
    }
    for name in ["", "Realm", "global", "sessions"] {
        assert_eq!(Scope::parse(name), None, "{name}");
    }
}

#[test]
fn set_001_bools_enums_and_ints_take_only_their_type_and_range() {
    let settings = settings();
    for (key, text, ok) in [
        ("video.vsync", "false", true),
        ("video.vsync", "1", false),
        ("video.vsync", "'true'", false),
        ("video.window_mode", "'borderless'", true),
        ("video.window_mode", "'fullscreen'", true),
        ("video.window_mode", "'maximised'", false),
        ("video.window_mode", "1", false),
        // `0, or 24 to 1,000`.
        ("video.refresh_rate", "0", true),
        ("video.refresh_rate", "24", true),
        ("video.refresh_rate", "1000", true),
        ("video.refresh_rate", "23", false),
        ("video.refresh_rate", "1001", false),
        ("video.refresh_rate", "60.0", false),
        // No "or 0" in these ranges: 0 is out of range.
        ("effects.primitive_limit", "0", false),
        ("effects.primitive_limit", "64", true),
        ("effects.primitive_limit", "1048576", true),
        ("effects.primitive_limit", "1048577", false),
        ("audio.effect_distance", "0", false),
        ("audio.effect_distance", "20", true),
        ("audio.effect_distance", "19", false),
    ] {
        assert_eq!(accepts(&settings, key, text), ok, "{key} = {text}");
    }
}

#[test]
fn set_001_floats_take_values_on_their_step_grid() {
    let settings = settings();
    for (key, text, ok) in [
        // 0.5 to 2.0, step 0.05.
        ("video.brightness", "0.5", true),
        ("video.brightness", "0.55", true),
        ("video.brightness", "2.0", true),
        ("video.brightness", "1", true),
        ("video.brightness", "0.52", false),
        ("video.brightness", "0.45", false),
        ("video.brightness", "2.05", false),
        ("video.brightness", "'auto'", false),
        ("video.brightness", "true", false),
        // `auto` or 1 to 3, step 0.25.
        ("ui.scale", "'auto'", true),
        ("ui.scale", "1.25", true),
        ("ui.scale", "3", true),
        ("ui.scale", "1.1", false),
        ("ui.scale", "3.25", false),
        ("ui.scale", "0.75", false),
        ("ui.scale", "'large'", false),
        // 0 to 1, step 0.01.
        ("audio.master_volume", "0.37", true),
        ("audio.master_volume", "0", true),
        ("audio.master_volume", "0.375", false),
        ("audio.master_volume", "1.01", false),
        ("audio.master_volume", "-0.01", false),
        ("audio.master_volume", "nan", false),
        ("audio.master_volume", "inf", false),
    ] {
        assert_eq!(accepts(&settings, key, text), ok, "{key} = {text}");
    }
    // The grid starts at the range's minimum, not at zero.
    let offset = SettingType::Float {
        min: 0.1,
        max: 1.1,
        step: 0.25,
        auto: false,
    };
    for (text, ok) in [
        ("0.1", true),
        ("0.35", true),
        ("0.85", true),
        ("1.1", true),
        ("0.25", false),
        ("0.5", false),
        ("1.0", false),
    ] {
        assert_eq!(offset.accepts(&value(text)), ok, "{text}");
    }
}

#[test]
fn set_013_strings_are_bounded_and_the_language_is_a_tag() {
    let settings = settings();
    let long = |n: usize| format!("'{}'", "a".repeat(n));
    for (key, text, ok) in [
        ("interface.language", "''".to_owned(), true),
        ("interface.language", "'en'".to_owned(), true),
        ("interface.language", "'pt-BR'".to_owned(), true),
        ("interface.language", "'not a tag'".to_owned(), false),
        ("interface.language", "'-en'".to_owned(), false),
        ("interface.language", "1".to_owned(), false),
        // Any text names a monitor, up to 128 bytes.
        ("video.monitor", "''".to_owned(), true),
        ("video.monitor", "'Display 2 (HDMI)'".to_owned(), true),
        ("video.monitor", long(128), true),
        ("video.monitor", long(129), false),
        ("video.monitor", "2".to_owned(), false),
    ] {
        assert_eq!(accepts(&settings, key, &text), ok, "{key} = {text}");
    }
}

#[test]
fn set_010_pairs_take_two_integers_in_range() {
    let settings = settings();
    for (text, ok) in [
        ("[1280, 720]", true),
        ("[640, 16384]", true),
        ("[639, 720]", false),
        ("[1280, 16385]", false),
        ("[1280]", false),
        ("[1280, 720, 1]", false),
        ("[1280.0, 720]", false),
        ("1280", false),
    ] {
        assert_eq!(accepts(&settings, "video.resolution", text), ok, "{text}");
    }
    assert!(accepts(
        &settings,
        "state.window_position",
        "[-2147483648, 2147483647]"
    ));
    assert!(!accepts(&settings, "state.window_position", "[0, 2147483648]"));
}

#[test]
fn set_012_bindings_map_actions_to_at_most_four_chords() {
    let settings = settings();
    for (text, ok) in [
        ("{}", true),
        ("{ move_forward = [] }", true),
        ("{ move_forward = ['KeyW', 'Shift+ArrowUp'] }", true),
        ("{ 'hotkey:3' = ['Digit3'], 'window:chat' = ['Ctrl+KeyC'] }", true),
        ("{ move_forward = ['KeyW', 'KeyI', 'ArrowUp', 'Numpad8'] }", true),
        (
            "{ move_forward = ['KeyW', 'KeyI', 'ArrowUp', 'Numpad8', 'KeyT'] }",
            false,
        ),
        ("{ fly_upwards = ['KeyW'] }", false),
        ("{ escape = ['Escape'] }", false),
        ("{ move_forward = ['NoSuchKey'] }", false),
        ("{ move_forward = [1] }", false),
        ("{ move_forward = 'KeyW' }", false),
        ("['KeyW']", false),
    ] {
        assert_eq!(accepts(&settings, "input.bindings", text), ok, "{text}");
    }
}

#[test]
fn set_015_id_lists_hold_at_most_their_bound_of_u32_ids() {
    let settings = settings();
    let ids = |n: usize| format!("[{}]", vec!["7"; n].join(", "));
    assert!(accepts(&settings, "quests.tracked", "[]"));
    assert!(accepts(&settings, "quests.tracked", "[0, 4294967295]"));
    assert!(accepts(&settings, "quests.tracked", &ids(16)));
    assert!(!accepts(&settings, "quests.tracked", &ids(17)));
    assert!(!accepts(&settings, "quests.tracked", "[-1]"));
    assert!(!accepts(&settings, "quests.tracked", "[4294967296]"));
    assert!(!accepts(&settings, "quests.tracked", "['7']"));
    assert!(!accepts(&settings, "quests.tracked", "7"));
    assert!(accepts(&settings, "state.tips_seen", &ids(4096)));
    assert!(!accepts(&settings, "state.tips_seen", &ids(4097)));
}

#[test]
fn set_015_hotkey_rows_hold_layout_page_slot_and_a_typed_ref() {
    let settings = settings();
    let row = |layout: &str, page: &str, slot: &str, r: &str| {
        format!("[{{ layout = {layout}, page = {page}, slot = {slot}, ref = '{r}' }}]")
    };
    let command = |len: usize| format!("command:{}", "a".repeat(len - "command:".len()));
    for (text, ok) in [
        (row("0", "0", "0", "action:move_forward"), true),
        (row("255", "255", "255", "skill:4294967295"), true),
        (row("1", "2", "3", "item:7"), true),
        (row("1", "2", "3", "command:sit_down"), true),
        (row("1", "2", "3", &command(64)), true),
        (row("1", "2", "3", &command(65)), false),
        (row("256", "0", "0", "item:7"), false),
        (row("0", "256", "0", "item:7"), false),
        (row("0", "0", "256", "item:7"), false),
        (row("0", "0", "-1", "item:7"), false),
        (row("0", "0", "0", "action:fly_upwards"), false),
        (row("0", "0", "0", "command:Sit"), false),
        (row("0", "0", "0", "skill:x"), false),
        (row("0", "0", "0", "item:-1"), false),
        (row("0", "0", "0", "spell:7"), false),
        (row("0", "0", "0", "item7"), false),
        ("[{ layout = 0, page = 0, slot = 0 }]".to_owned(), false),
        ("[{ layout = 0, page = 0, ref = 'item:7' }]".to_owned(), false),
        ("[{ layout = 0, slot = 0, ref = 'item:7' }]".to_owned(), false),
        ("[{ page = 0, slot = 0, ref = 'item:7' }]".to_owned(), false),
        ("[{ layout = 0, page = 0, slot = 0, ref = 7 }]".to_owned(), false),
        (
            "[{ layout = 0, page = 0, slot = 0, ref = 'item:7', extra = 1 }]".to_owned(),
            false,
        ),
        ("['item:7']".to_owned(), false),
        ("{ a = 1 }".to_owned(), false),
    ] {
        assert_eq!(accepts(&settings, "state.hotkeys", &text), ok, "{text}");
    }
    let many = |n: usize| {
        format!(
            "[{}]",
            vec!["{ layout = 0, page = 0, slot = 0, ref = 'item:7' }"; n].join(", ")
        )
    };
    assert!(accepts(&settings, "state.hotkeys", &many(768)));
    assert!(!accepts(&settings, "state.hotkeys", &many(769)));
}

#[test]
fn set_015_map_notes_hold_page_kind_position_and_short_text() {
    let settings = settings();
    let note = |page: &str, kind: &str, u: &str, v: &str, text: &str| {
        format!("[{{ page = {page}, kind = {kind}, u = {u}, v = {v}, text = '{text}' }}]")
    };
    let forty = "x".repeat(40);
    let forty_one = "x".repeat(41);
    for (text, ok) in [
        (note("0", "0", "0.25", "-0.5", "camp"), true),
        (note("65535", "255", "12", "-3", &forty), true),
        (note("0", "0", "3.4e38", "-3.4e38", ""), true),
        (note("65536", "0", "0", "0", "camp"), false),
        (note("0", "256", "0", "0", "camp"), false),
        (note("-1", "0", "0", "0", "camp"), false),
        (note("0", "0", "3.5e38", "0", "camp"), false),
        (note("0", "0", "0", "-3.5e38", "camp"), false),
        (note("0", "0", "inf", "0", "camp"), false),
        (note("0", "0", "nan", "0", "camp"), false),
        (note("0", "0", "'0'", "0", "camp"), false),
        (note("0", "0", "0", "0", &forty_one), false),
        (
            "[{ page = 0, kind = 0, u = 0, v = 0, text = 5 }]".to_owned(),
            false,
        ),
        ("[{ page = 0, kind = 0, u = 0, v = 0 }]".to_owned(), false),
        ("[{ page = 0, kind = 0, u = 0, text = '' }]".to_owned(), false),
        ("[{ page = 0, kind = 0, v = 0, text = '' }]".to_owned(), false),
        ("[{ page = 0, u = 0, v = 0, text = '' }]".to_owned(), false),
        ("[{ kind = 0, u = 0, v = 0, text = '' }]".to_owned(), false),
        (
            "[{ page = 0, kind = 0, u = 0, v = 0, text = '', pin = true }]".to_owned(),
            false,
        ),
    ] {
        assert_eq!(accepts(&settings, "state.map_notes", &text), ok, "{text}");
    }
    let many = |n: usize| {
        format!(
            "[{}]",
            vec!["{ page = 0, kind = 0, u = 0, v = 0, text = '' }"; n].join(", ")
        )
    };
    assert!(accepts(&settings, "state.map_notes", &many(256)));
    assert!(!accepts(&settings, "state.map_notes", &many(257)));
}

#[test]
fn set_015_familiar_bar_rows_hold_a_slot_and_a_skill() {
    let settings = settings();
    for (text, ok) in [
        ("[{ slot = 0, skill = 0 }]", true),
        ("[{ slot = 255, skill = 4294967295 }]", true),
        ("[{ slot = 256, skill = 1 }]", false),
        ("[{ slot = 1, skill = 4294967296 }]", false),
        ("[{ slot = 1, skill = -1 }]", false),
        ("[{ slot = 1 }]", false),
        ("[{ skill = 1 }]", false),
        ("[{ slot = 1, skill = 1, page = 0 }]", false),
        ("[{ slot = 1, skill = '1' }]", false),
    ] {
        assert_eq!(accepts(&settings, "state.familiar_bar", text), ok, "{text}");
    }
    let many = |n: usize| format!("[{}]", vec!["{ slot = 0, skill = 1 }"; n].join(", "));
    assert!(accepts(&settings, "state.familiar_bar", &many(16)));
    assert!(!accepts(&settings, "state.familiar_bar", &many(17)));
}

#[test]
fn set_015_windows_map_at_most_128_window_names_to_rows() {
    let settings = settings();
    let windows = |n: usize| {
        let rows: Vec<String> = (0..n).map(|i| format!("w{i} = {{ x = {i} }}")).collect();
        format!("{{ {} }}", rows.join(", "))
    };
    assert!(accepts(&settings, "state.windows", "{}"));
    assert!(accepts(&settings, "state.windows", &windows(128)));
    assert!(!accepts(&settings, "state.windows", &windows(129)));
    for (text, ok) in [
        ("{ chat = { x = -5, y = 2147483647, w = 0, h = 10 } }", true),
        ("{ chat = { visible = false, locked = true } }", true),
        (
            "{ chat = { layout = 1, dock = { to = 'hotkey_bar', side = 'left' } } }",
            true,
        ),
        ("{ Chat = { x = 1 } }", false),
        ("{ '2chat' = { x = 1 } }", false),
        ("{ chat = 1 }", false),
        ("{ chat = { y = -2147483649 } }", false),
        ("{ chat = { h = 2147483648 } }", false),
        ("{ chat = { locked = 'yes' } }", false),
        (
            "{ chat = { dock = { to = 'hotkey_bar', side = 'left', gap = 1 } } }",
            false,
        ),
        ("[{ x = 1 }]", false),
    ] {
        assert_eq!(accepts(&settings, "state.windows", text), ok, "{text}");
    }
    // The window rows are a map, never a list of rows.
    let list = SettingType::Records {
        kind: RecordKind::Windows,
        max_items: 4,
    };
    assert!(!list.accepts(&value("[{ x = 1 }]")));
}

// SET-005: where a row's default is "profile `x`", the setting names that profile key.
#[test]
fn set_005_rows_name_the_profile_keys_their_defaults_come_from() {
    let settings = settings();
    for (key, from) in [
        ("video.view_distance", "view.distance_max"),
        ("video.terrain_detail", "terrain.lod"),
        ("effects.primitive_limit", "render.transparent_max"),
        ("interface.cursor", "ui.cursor"),
        ("interface.damage_numbers", "effects.damage_numbers"),
        ("interface.alerts", "hud.alerts.enabled"),
        ("interface.minimap_alpha", "hud.minimap.alpha_steps"),
        ("interface.buffs_per_row", "hud.buffs.per_row"),
        ("audio.master_volume", "audio.defaults.master_volume"),
        ("audio.music", "audio.defaults.music"),
        ("audio.music_volume", "audio.defaults.music_volume"),
        ("audio.effects", "audio.defaults.effects"),
        ("audio.effects_volume", "audio.defaults.effects_volume"),
        ("audio.ambience_volume", "audio.defaults.ambience_volume"),
        ("audio.effect_distance", "audio.defaults.effect_distance"),
        ("audio.mute_in_background", "audio.defaults.mute_in_background"),
        ("state.camera_view", "camera.start_view"),
        ("input.drag_motion", "controls.drag_motion"),
    ] {
        assert_eq!(settings[key].default_from, Some(from), "{key}");
    }
    for key in ["video.vsync", "video.brightness", "ui.scale", "state.hotkeys"] {
        assert_eq!(settings[key].default_from, None, "{key}");
    }
}

// SET-010, SET-013: rows whose range depends on the platform, the device, the release or developer mode.
#[test]
fn set_010_rows_with_runtime_ranges_name_their_availability() {
    let settings = settings();
    for (key, availability) in [
        ("video.window_mode", Availability::WindowMode),
        ("video.resolution", Availability::Resolution),
        ("video.monitor", Availability::Monitor),
        ("video.refresh_rate", Availability::RefreshRate),
        ("video.msaa", Availability::Msaa),
        ("interface.language", Availability::Language),
        ("interface.cursor", Availability::CursorLayout),
        ("interface.stats_overlay", Availability::DeveloperFull),
        ("video.vsync", Availability::Always),
        ("video.frame_cap", Availability::Always),
        ("interface.stats_corner", Availability::Always),
    ] {
        assert_eq!(settings[key].availability, availability, "{key}");
    }
}

// SET-015: remembered state is the `state.*` rows and `quests.tracked`; the settings window shows the rest.
#[test]
fn set_015_only_remembered_state_is_remembered() {
    let settings = settings();
    for (key, setting) in &settings {
        let remembered = key.starts_with("state.") || key == "quests.tracked";
        assert_eq!(setting.remembered, remembered, "{key}");
    }
    // Remembered rows with no stored value yet have no default.
    assert_eq!(settings["state.last_world_group"].default, None);
    assert_eq!(settings["state.window_position"].default, None);
}

// SET-005, SET-012, SET-013: where a row's default is "profile `x`", a profile that sets `x` gives the default,
// and the rows bounded by a profile value take that bound.
#[test]
fn set_005_a_profile_value_gives_the_default_and_the_bound() {
    let source = MemorySource::new()
        .with(MANIFEST_ID, common::manifest("1.2", &["hud", "controls"], &[]))
        .with(
            cs_profile::value_file("hud"),
            "alerts.enabled = false\nminimap.alpha_steps = 5\nbuffs.per_row = 12\n",
        )
        .with(cs_profile::value_file("controls"), "drag_motion = 'cursor'\n");
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    let settings = schema(&profile);
    assert_eq!(settings["interface.alerts"].default, Some(Value::Boolean(false)));
    assert_eq!(
        settings["interface.minimap_alpha"].default,
        Some(Value::Integer(5))
    );
    assert_eq!(
        settings["interface.buffs_per_row"].default,
        Some(Value::Integer(12))
    );
    assert_eq!(
        settings["input.drag_motion"].default,
        Some(Value::String("cursor".into()))
    );
    for (key, max) in [("interface.minimap_alpha", 5), ("interface.buffs_per_row", 12)] {
        assert!(accepts(&settings, key, "0"), "{key}");
        assert!(accepts(&settings, key, &max.to_string()), "{key}");
        assert!(!accepts(&settings, key, &(max + 1).to_string()), "{key}");
    }
}
