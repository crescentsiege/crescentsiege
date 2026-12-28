//! Profile acceptance for T-HUD-01, T-ENT-06 and T-ENT-14, and the profile interfaces.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use cs_formats::{
    strings::{self, Catalog},
    table::{NoResolver, RowInput, TableBuilder, compile_with_schema, ids},
};
use cs_profile::{
    EngineTables, FolderSource, LoadError, MANIFEST_ID, MemorySource, Origin, Profile, ProfileSchema,
    ProfileValue, ValueType,
    engine::{self, entities, hud},
};

#[test]
fn q1031_hud_012_validates_own_nation_terms() {
    for condition in ["own_nation:2", "kind:player & !own_nation:2"] {
        let contents = format!("target.colours = [{{when='{condition}', colour=1}}]");
        assert!(load(&source("hud", &contents)).is_ok(), "{condition}");
    }
    for condition in [
        "own_nation:",
        "own_nation:-1",
        "!own_nation:256",
        "own_nation:two",
    ] {
        let contents = format!("target.colours = [{{when='{condition}', colour=1}}]");
        assert_problem(
            load(&source("hud", &contents)).unwrap_err(),
            hud::FILE,
            "target.colours[0].when",
        );
    }
}

fn source(group: &str, values: &str) -> MemorySource {
    let groups = if group.is_empty() { vec![] } else { vec![group] };
    let src = MemorySource::new().with(MANIFEST_ID, common::manifest("3.0", &groups, &[]));
    if group.is_empty() {
        src
    } else {
        src.with(cs_profile::value_file(group), values)
    }
}

fn load(source: &MemorySource) -> Result<Profile, LoadError> {
    Profile::load(
        source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

fn assert_problem(error: LoadError, file: &str, key: &str) {
    assert!(
        error.problems.iter().any(|p| p.file == file
            && p.key.as_deref().is_some_and(|name| name == key
                || name.starts_with(&format!("{key}["))
                || name.starts_with(&format!("{key}.")))),
        "expected {file} {key}, got {error}"
    );
}

#[test]
fn q_1539_q_1541_combat_presentation_keys_validate_defaults_and_values() {
    use cs_profile::engine::controls::CONTROLS_FILE;
    use entities::{EntitySettings, OwnSwing};

    let defaults = load(&source("", "")).unwrap();
    assert_eq!(
        EntitySettings::from_profile(&defaults).own_swing,
        OwnSwing::OnResult
    );
    assert_eq!(defaults.bool("controls.chase_after_swing"), Some(false));
    for (value, expected) in [
        ("on_result", OwnSwing::OnResult),
        ("predicted", OwnSwing::Predicted),
    ] {
        let profile = load(
            &source("entities", &format!("own_swing='{value}'"))
                .with(CONTROLS_FILE, "[controls]\nchase_after_swing=true"),
        )
        .unwrap();
        assert_eq!(EntitySettings::from_profile(&profile).own_swing, expected);
        assert_eq!(profile.bool("controls.chase_after_swing"), Some(true));
    }
    assert_problem(
        load(&source("entities", "own_swing='always'")).unwrap_err(),
        entities::FILE,
        "own_swing",
    );
    assert_problem(
        load(&source("", "").with(CONTROLS_FILE, "[controls]\nchase_after_swing='true'")).unwrap_err(),
        CONTROLS_FILE,
        "controls.chase_after_swing",
    );
}

#[test]
fn t_ent_130_audit_settings_have_the_engine_defaults() {
    let profile = load(&source("", "")).unwrap();
    for (key, expected) in [
        ("move_action", "mode".into()),
        ("run_threshold", 3.0.into()),
        ("stance_when", "after_strike".into()),
        ("idle_judge", "each_frame".into()),
        ("struck_while_moving", "none".into()),
        ("miss_presentation", "none".into()),
        ("death_styles", ProfileValue::List(Vec::new())),
        ("death_push.speed", 0.0.into()),
        ("death_push.hold", 0.0.into()),
        ("death_push.end", 0.0.into()),
        ("death_push.base", 1.0.into()),
        ("death_push.radius_factor", 0.0.into()),
        ("form_sit_effect", ProfileValue::Unset),
    ] {
        let key = format!("entities.{key}");
        assert_eq!(profile.get(&key), Some(&expected), "{key}");
        assert_eq!(profile.origin(&key), Some(&Origin::Default), "{key}");
    }
    let invalid = source("entities", "death_push = { hold = 2, end = 1 }");
    assert_problem(load(&invalid).unwrap_err(), entities::FILE, "death_push.end");
}

#[test]
fn t_ent_056_form_bindings_accept_random_weights_and_check_their_length() {
    let binding = "[[binding]]\nkind = ['form']\naction = 'idle'\nclips = [0, 'idle_alt']\nchoice = 'random'";
    let src = |weights| {
        source("entities", "").with(entities::BINDINGS_FILE, format!("{binding}\nweights = {weights}"))
    };
    let profile = load(&src("[0, 7]")).unwrap();
    let row = &profile.animation_bindings()[0];
    assert_eq!(row.kind, [entities::AnimationKind::Form]);
    assert_eq!(row.weights.as_deref(), Some([0, 7].as_slice()));
    assert_problem(
        load(&src("[7]")).unwrap_err(),
        entities::BINDINGS_FILE,
        "binding[0].weights",
    );
}

#[test]
fn t_inp_15_camera_drag_and_edge_profile_values_are_typed() {
    let defaults = load(&source("", "")).unwrap();
    assert_eq!(defaults.str("controls.drag_motion"), Some("raw"));
    assert_eq!(defaults.bool("controls.edge_turn_alive"), Some(true));
    let file = engine::controls::CONTROLS_FILE;
    let profile =
        load(&source("", "").with(file, "drag_motion = 'cursor'\nedge_turn_alive = false")).unwrap();
    assert_eq!(profile.str("controls.drag_motion"), Some("cursor"));
    assert_eq!(profile.bool("controls.edge_turn_alive"), Some(false));
    for (key, value) in [("drag_motion", "'other'"), ("edge_turn_alive", "'false'")] {
        let error = load(&source("", "").with(file, format!("{key} = {value}"))).unwrap_err();
        assert_problem(error, file, key);
    }
}

#[test]
fn t_inp_15_target_miss_actions_are_validated() {
    use cs_profile::engine::controls::{CONTROLS_FILE, TARGET_ACTIONS, targeting_miss_clears};

    assert!(
        targeting_miss_clears(&load(&source("", "")).unwrap())
            .next()
            .is_none()
    );
    let actions = format!("miss_clears = {TARGET_ACTIONS:?}");
    let separate = load(&source("targeting", &actions)).unwrap();
    assert_eq!(
        targeting_miss_clears(&separate).collect::<Vec<_>>(),
        TARGET_ACTIONS
    );
    let controls = source("", "").with(CONTROLS_FILE, format!("[targeting]\n{actions}"));
    assert_eq!(
        targeting_miss_clears(&load(&controls).unwrap()).collect::<Vec<_>>(),
        TARGET_ACTIONS
    );

    for invalid in [
        "'target_nearest_enemy'",
        "['auto_attack']",
        "[1]",
        "['target_next_party', 'target_next_party', 'target_next_party', 'target_next_party', 'target_next_party']",
    ] {
        let values = source("targeting", &format!("miss_clears = {invalid}"));
        assert_problem(
            load(&values).unwrap_err(),
            "profile/targeting.toml",
            "miss_clears",
        );
    }
}

#[test]
fn t_hud_01_t_ent_14_every_key_loads_defaults_and_rejects_wrong_type() {
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let bare = load(&source("", "")).unwrap();
    let groups = ["hud", "entities", "lod", "npc", "emote"];
    for entry in schema.entries().filter(|e| groups.contains(&e.group())) {
        assert_eq!(bare.get(&entry.name), Some(&entry.default), "{}", entry.name);
        assert_eq!(bare.origin(&entry.name), Some(&Origin::Default), "{}", entry.name);
        let (group, key) = entry.name.split_once('.').unwrap();
        let file = cs_profile::value_file(group);
        let valid = source(group, &format!("{key} = {}", entry.default));
        let profile =
            Profile::load(&valid, &schema, &tables).unwrap_or_else(|e| panic!("{}: {e}", entry.name));
        assert_eq!(profile.get(&entry.name), Some(&entry.default), "{}", entry.name);
        assert_eq!(profile.origin(&entry.name), Some(&Origin::File(file.clone())));
        let invalid = source(group, &format!("{key} = 1979-05-27"));
        assert_problem(Profile::load(&invalid, &schema, &tables).unwrap_err(), &file, key);
        check_bounds(&entry.ty, &entry.name);
    }

    assert_eq!(
        entities::EntitySettings::from_profile(&bare),
        entities::EntitySettings::default()
    );
    assert_eq!(hud::HudSettings::from_profile(&bare), hud::HudSettings::default());
    assert_eq!(
        entities::ShadowSettings::from_profile(&bare),
        entities::ShadowSettings::default()
    );
    assert!(bare.animation_bindings().is_empty());
    assert!(entities::actions(&bare).is_empty());
    assert!(entities::weapon_kinds(&bare).is_empty());
    assert!(entities::placeholder_character(&bare).is_none());
    assert_eq!(entities::lod_thresholds(&bare).unwrap().rows(), &[vec![f32::MAX]]);
    assert_eq!(hud::buffs_icon(&bare), [32.0, 32.0]);
    assert_eq!(hud::chat_max_size(&bare), [0.6, 0.7]);
    assert_eq!(hud::chat_channels(&bare).len(), 6);
    assert_eq!(
        hud::chat_channels(&bare)[2].send,
        Some(hud::ChatProtocolChannel::Whisper)
    );
    assert_eq!(hud::chat_channels(&bare)[5].route, hud::ChatRoute::Info);
    assert_eq!(hud::chat_views(&bare).len(), 4);
    assert!(hud::chat_views(&bare)[2].fade && hud::chat_views(&bare)[2].output_only);
    assert_eq!(hud::notices(&bare)["system"].show, hud::NoticeShow::Banner);
    assert_eq!(hud::vitals_layers(&bare)[0].delay, 0.3);
    assert_eq!(
        hud::target_marker_classes(&bare)[0].ring_ground,
        hud::RingGround::Vertex
    );
    assert_eq!(hud::ColourRuleUse::NpcPlate.colours(&bare).default, 0xffc0c0ff);
    assert!(
        hud::ColourRuleUse::Minimap
            .colours(&bare)
            .rules
            .last()
            .unwrap()
            .on_top
    );
    assert_eq!(hud::TextStyleRole::Banner.style(&bare).size, 33.0);
}

/// HUD-150 (Q-1910): `hud.minimap.start_visible` is an optional bool that is false when absent.
#[test]
fn hud_150_minimap_start_visible_defaults_false_and_parses() {
    let key = "hud.minimap.start_visible";
    let bare = load(&source("", "")).unwrap();
    assert_eq!(bare.bool(key), Some(false));
    assert_eq!(bare.origin(key), Some(&Origin::Default));
    for (value, expected) in [("true", true), ("false", false)] {
        let profile = load(&source("hud", &format!("minimap.start_visible = {value}"))).unwrap();
        assert_eq!(profile.bool(key), Some(expected), "{value}");
        assert_eq!(
            profile.origin(key),
            Some(&Origin::File(cs_profile::value_file("hud")))
        );
    }
    let wrong = load(&source("hud", "minimap.start_visible = 1")).unwrap_err();
    assert_problem(wrong, &cs_profile::value_file("hud"), "minimap.start_visible");
}

/// HUD-052A (Q-2433): `hud.target.frame` is unset by default; a frame setting reads with its rows and picks a
/// player's frame by plain zone, kingship and rank mark; frame numbers past `frames`, a repeated frame, bad paths,
/// an unknown kind and more than 32 frames are refused.
#[test]
fn hud_052a_q2433_target_frame_defaults_reads_and_validates() {
    let bare = load(&source("", "")).unwrap();
    assert_eq!(hud::target_frame(&bare), None);
    let good = "target.frame = { frames = ['a', 'b', 'c'], object = 2, npc = 2, monster = 0, unranked = 1, \
        king = 0, players = [{ marks = [20, 30], frame = 0 }, { marks = [21], frame = 2 }], plain_zones = [5], \
        mark = 'mark_pos', bars = [{ frames = [0], for = ['monster'], bar = 'long/bar' }, { bar = 'short/bar' }], \
        cover = 'cover', cover_for = ['npc'] }";
    let profile = load(&source("hud", good)).unwrap();
    let frame = hud::target_frame(&profile).unwrap();
    assert_eq!(frame.frames, ["a", "b", "c"]);
    assert_eq!(frame.cover_for, [hud::TargetKind::Npc]);
    assert_eq!(frame.player(Some(5), true, 20), 2);
    assert_eq!(frame.player(Some(6), true, 20), 0);
    assert_eq!(frame.player(None, false, 30), 0);
    assert_eq!(frame.player(None, false, 21), 2);
    assert_eq!(frame.player(None, false, 0), 1);
    assert_eq!(frame.player(None, false, 99), 1);
    assert_eq!(frame.bar(0, hud::TargetKind::Monster).unwrap().bar, "long/bar");
    assert_eq!(frame.bar(0, hud::TargetKind::Npc).unwrap().bar, "short/bar");
    assert_eq!(frame.bar(1, hud::TargetKind::Monster).unwrap().bar, "short/bar");
    let base = "frames = ['a', 'b'], object = 1, npc = 1, monster = 0, unranked = 1";
    let file = cs_profile::value_file("hud");
    let too_many = (0..33).map(|n| format!("'f{n}'")).collect::<Vec<_>>().join(", ");
    for invalid in [
        format!("target.frame = {{ {base}, king = 2 }}"),
        "target.frame = { frames = ['a'], object = 1, npc = 0, monster = 0, unranked = 0 }".to_owned(),
        format!("target.frame = {{ {base}, players = [{{ marks = [1], frame = 5 }}] }}"),
        format!("target.frame = {{ {base}, bars = [{{ frames = [3], bar = 'x' }}] }}"),
        format!("target.frame = {{ {base}, bars = [{{ bar = '' }}] }}"),
        format!("target.frame = {{ {base}, bars = [{{ for = ['item'], bar = 'x' }}] }}"),
        format!("target.frame = {{ {base}, mark = 'a//b' }}"),
        "target.frame = { frames = ['a', 'a'], object = 0, npc = 0, monster = 0, unranked = 0 }".to_owned(),
        format!("target.frame = {{ frames = [{too_many}], object = 0, npc = 0, monster = 0, unranked = 0 }}"),
        "target.frame = { frames = ['a'], npc = 0, monster = 0, unranked = 0 }".to_owned(),
    ] {
        let error = load(&source("hud", &invalid)).unwrap_err();
        assert_problem(error, &file, "target.frame");
    }
}

/// HUD-052A (Q-2518): `hud.target.frame.nation_marks` is empty by default and reads `{ nation, texture }` rows, the
/// first row naming a nation giving its texture; more than 8 rows, a nation past u8, a bad asset ID, a missing field
/// or an unknown one are refused.
#[test]
fn hud_052a_q2518_nation_marks_default_reads_and_refusals() {
    let base = "frames = ['a', 'b'], object = 1, npc = 1, monster = 0, unranked = 1, mark = 'mark_pos'";
    let bare = load(&source("hud", &format!("target.frame = {{ {base} }}"))).unwrap();
    let frame = hud::target_frame(&bare).unwrap();
    assert!(frame.nation_marks.is_empty());
    assert_eq!(frame.nation_mark(1), None);

    let rows = "[{ nation = 1, texture = 'ui/marks/one.ktx2' }, { nation = 2, texture = 'ui/marks/two.ktx2' }, \
        { nation = 1, texture = 'ui/marks/later.ktx2' }]";
    let profile = load(&source(
        "hud",
        &format!("target.frame = {{ {base}, nation_marks = {rows} }}"),
    ))
    .unwrap();
    let frame = hud::target_frame(&profile).unwrap();
    assert_eq!(frame.nation_marks.len(), 3);
    assert_eq!(frame.nation_mark(1), Some("ui/marks/one.ktx2"));
    assert_eq!(frame.nation_mark(2), Some("ui/marks/two.ktx2"));
    assert_eq!(frame.nation_mark(3), None);
    let eight = (0..8)
        .map(|nation| format!("{{ nation = {nation}, texture = 'ui/marks/n{nation}.ktx2' }}"))
        .collect::<Vec<_>>()
        .join(", ");
    let profile = load(&source(
        "hud",
        &format!("target.frame = {{ {base}, nation_marks = [{eight}] }}"),
    ))
    .unwrap();
    assert_eq!(hud::target_frame(&profile).unwrap().nation_marks.len(), 8);

    let nine = (0..9)
        .map(|nation| format!("{{ nation = {nation}, texture = 'ui/marks/n{nation}.ktx2' }}"))
        .collect::<Vec<_>>()
        .join(", ");
    let file = cs_profile::value_file("hud");
    for marks in [
        format!("[{nine}]"),
        "[{ nation = 256, texture = 'ui/marks/one.ktx2' }]".to_owned(),
        "[{ nation = -1, texture = 'ui/marks/one.ktx2' }]".to_owned(),
        "[{ nation = 1, texture = '../outside.ktx2' }]".to_owned(),
        "[{ nation = 1 }]".to_owned(),
        "[{ texture = 'ui/marks/one.ktx2' }]".to_owned(),
        "[{ nation = 1, texture = 'ui/marks/one.ktx2', size = 16 }]".to_owned(),
        "{ nation = 1, texture = 'ui/marks/one.ktx2' }".to_owned(),
    ] {
        let error = load(&source(
            "hud",
            &format!("target.frame = {{ {base}, nation_marks = {marks} }}"),
        ))
        .unwrap_err();
        assert_problem(error, &file, "target.frame");
    }
}

fn check_bounds(ty: &ValueType, key: &str) {
    let accepted = |value: ProfileValue| assert!(ty.accept(value.clone()).is_ok(), "{key}: {value}");
    let rejected = |value: ProfileValue| assert!(ty.accept(value.clone()).is_err(), "{key}: {value}");
    match ty {
        ValueType::Int { min, max } => {
            accepted((*min).into());
            accepted((*max).into());
            if let Some(below) = min.checked_sub(1) {
                rejected(below.into());
            }
            if let Some(above) = max.checked_add(1) {
                rejected(above.into());
            }
        }
        ValueType::Float { min, max } => {
            accepted((*min).into());
            accepted((*max).into());
            rejected(min.next_down().into());
            rejected(max.next_up().into());
            rejected(f64::NAN.into());
        }
        ValueType::String { max_len } => {
            accepted("x".repeat(*max_len as usize).into());
            rejected("x".repeat(*max_len as usize + 1).into());
        }
        ValueType::Symbol { max_len } => {
            accepted("x".repeat(*max_len as usize).into());
            rejected("x".repeat(*max_len as usize + 1).into());
            rejected("Not a symbol".into());
        }
        ValueType::List { item, max_items, .. } => {
            rejected(ProfileValue::List(vec![false.into(); *max_items as usize + 1]));
            check_bounds(item, key);
        }
        ValueType::Record(fields) => {
            for field in fields {
                check_bounds(&field.ty, key);
            }
        }
        ValueType::Map {
            key: key_ty,
            value,
            max_items,
        } => {
            rejected(ProfileValue::Record(
                (0..=*max_items).map(|i| (i.to_string(), false.into())).collect(),
            ));
            check_bounds(key_ty, key);
            check_bounds(value, key);
        }
        ValueType::OneOf(branches) => {
            for branch in branches {
                check_bounds(branch, key);
            }
        }
        ValueType::Optional(inner) => {
            accepted(ProfileValue::Unset);
            check_bounds(inner, key);
        }
        ValueType::Enum { values } => {
            for value in values {
                accepted(value.clone().into());
            }
            rejected("unlisted-name".into());
        }
        ValueType::StringId => {
            accepted("test.text".into());
            rejected("Invalid id".into());
        }
        ValueType::AssetId => {
            accepted("characters/test.cschr".into());
            rejected("../outside".into());
        }
        ValueType::Bool => {
            accepted(true.into());
            accepted(false.into());
            rejected(0.into());
        }
        ValueType::Duration { .. } => {}
    }
}

#[test]
fn t_hud_01_structured_keys_validate_rows_ranges_and_references() {
    for (key, contents) in [
        ("target.hp_poll", "target.hp_poll = 0.49"),
        ("target.hp_poll", "target.hp_poll = 60.01"),
        ("coords.z_sign", "coords.z_sign = 0"),
        ("chat.history", "chat.history = 51"),
        ("chat.max_input", "chat.max_input = 513"),
        ("target.hp_from_events", "target.hp_from_events = 'true'"),
        ("combat.missed_skills", "combat.missed_skills = 'false'"),
        ("minimap.zoom_min", "minimap.zoom_min = 7"),
        ("minimap.zoom_step", "minimap.zoom_step = 257"),
        ("minimap.repeat", "minimap.repeat = 61"),
        ("minimap.alpha_steps", "minimap.alpha_steps = 8"),
        ("cmd.max_words", "cmd.max_words = 256"),
        ("whisper.max", "whisper.max = 65"),
        ("notice.y", "notice.y = -16385"),
        ("buffs.max", "buffs.max = 0"),
        ("buffs.icon", "buffs.icon = [20.5, 20]"),
        ("minimap.dot", "minimap.dot = 2.5"),
        ("buffs.per_row", "buffs.per_row = 1025"),
        (
            "minimap.zoom_by_class",
            "minimap.zoom_by_class = [{ classes = [1], zoom = 0.5 }]",
        ),
        (
            "plate.npc.unload_to",
            "plate.npc.unload_from = 20\nplate.npc.unload_to = 10",
        ),
        (
            "target.level_colours",
            "target.level_colours = [{ min = 2, max = -2, colour = 0 }]",
        ),
        (
            "target.marker_classes",
            "target.marker_classes = [{ width = 2, height = 1, lift = 0, ring_ground = 'other' }]",
        ),
        (
            "target.colours",
            "target.colours = [{ when = 'npc_ally & alien', colour = 5 }]",
        ),
        (
            "minimap.colours",
            "minimap.colours = [{ when = 'player_ally', colour = -1 }]",
        ),
        ("plate.ranked", "plate.ranked = ['npc_enemy']"),
        (
            "chat.channels",
            "chat.channels = [{ name = 'good', prefix = 'ééé' }]",
        ),
        (
            "chat.channels",
            "chat.channels = [{ name = 'dup' }, { name = 'dup' }]",
        ),
        (
            "chat.channels",
            "chat.channels = [{ name = 'good', send = 'system' }]",
        ),
        (
            "chat.channels",
            "chat.channels = [{ name = 'good', receive = ['unmapped'] }]",
        ),
        (
            "chat.tabs",
            "chat.tabs = [{ button = 'tab', channels = ['unmapped'] }]",
        ),
        ("chat.views", "chat.views = [{ fade = 1 }]"),
        ("notices", "notices.test = { show = 'top', queue = 4 }"),
        ("notices", "notices.test = { show = 'top', passes = 0 }"),
        (
            "notices",
            "notices.test = { show = 'info', channel = 'unmapped' }",
        ),
        (
            "cmd.list",
            "cmd.list = [{ word = 'test.word', action = 'posturr' }]",
        ),
        (
            "cmd.list",
            "cmd.list = [{ word = 'test.word', action = 'emote', arg = 'text' }]",
        ),
        ("cmd.list", "cmd.list = [{ word = 'bad ID', action = 'posture' }]"),
        (
            "taskbar.buttons",
            "taskbar.buttons = [{ control = 'button', action = 'posture', show_when = 'squatting' }]",
        ),
        (
            "taskbar.buttons",
            "taskbar.buttons = [{ control = 'button', action = 'confirm_window', arg = { text = 'test.button' } }]",
        ),
        (
            "windows.hp_bar.ids",
            "windows.hp_bar.ids = { Text_HP = 'a', text_hp = 'b' }",
        ),
        ("windows.unknown", "windows.unknown.search = ['root']"),
        ("banner.style", "banner.style = { effect = 'blur' }"),
        (
            "alias",
            "alias = [{ zones = [1], names = ['test.name', 'Invalid ID'] }]",
        ),
        (
            "vitals.layers",
            "vitals.layers = [{ control = '', layer = 4, effect = 7 }]",
        ),
        ("target.marker", "target.marker = 'world/marker.glb'"),
        ("minimap.arrow", "minimap.arrow = '../upward'"),
    ] {
        assert_problem(load(&source("hud", contents)).unwrap_err(), hud::FILE, key);
    }
    for valid in [0.0, 0.5, 60.0] {
        let profile = load(&source("hud", &format!("target.hp_poll = {valid}"))).unwrap();
        assert_eq!(hud::HudSettings::from_profile(&profile).target_hp_poll, valid);
    }
    let over_limit = (0..33)
        .map(|i| format!("notices.kind{i} = {{ show = 'box' }}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_problem(
        load(&source("hud", &over_limit)).unwrap_err(),
        hud::FILE,
        "notices",
    );
    let profile = load(&source("hud", r#"
        windows.hp_bar = { search = ["root", "group"], ids = { Text_HP = "Health" } }
        chat.channels = [{ name = "say", prefix = "éé", send = "say", receive = ["say", "test"], requires = "own_clan" }]
        notices.test = { show = "chat", channel = "say", word_filter = true }
        target.marker_classes = [{ width = 2, height = 1, lift = 0, ring_ground = "centre" }]
        minimap.colours = { default = 0xff002244, rules = [{ when = "kind:npc & hostile", colour = 0xff000000, on_top = true }] }
        cmd.list = [{ word = "test.command.duel", action = "wkc.duel", prompt = "unless_player_target" }]
        taskbar.buttons = [{ control = "panel", action = "confirm_window", arg = { text = "test.open", window = "status" }, show_when = ["standing", "nation:4"] }]
        "#)).unwrap();
    assert_eq!(hud::WindowRole::HpBar.search(&profile), ["root", "group"]);
    assert_eq!(hud::WindowRole::HpBar.control_id(&profile, "text_hp"), "Health");
    assert_eq!(
        hud::WindowRole::HpBar.control_id(&profile, "Text_MSP"),
        "Text_MSP"
    );
    assert_eq!(hud::chat_channels(&profile)[0].prefix, "éé");
    assert_eq!(hud::notices(&profile)["test"].timing.passes, 1);
    assert_eq!(
        hud::target_marker_classes(&profile)[0].ring_ground,
        hud::RingGround::Centre
    );
    assert_eq!(hud::commands(&profile)[0].action, hud::Action::Duel);
    assert!(matches!(
        hud::taskbar_buttons(&profile)[0].arg,
        Some(hud::ActionArgument::ConfirmWindow(_))
    ));
    assert_eq!(hud::ColourRuleUse::Minimap.colours(&profile).default, 0xff002244);
}

// HUD-056 (Q-2514): `hud.target.trail_rate` is 40 per second by default and takes values above 0 up to 10,000.
#[test]
fn hud_056_q2514_trail_rate_defaults_bounds_and_refusals() {
    let profile = load(&source("hud", "")).unwrap();
    assert_eq!(hud::HudSettings::from_profile(&profile).target_trail_rate, 40.0);
    for valid in [0.001, 40.0, 10_000.0] {
        let profile = load(&source("hud", &format!("target.trail_rate = {valid}"))).unwrap();
        assert_eq!(hud::HudSettings::from_profile(&profile).target_trail_rate, valid);
    }
    for invalid in ["0", "0.0", "-1.0", "10000.01", "'fast'"] {
        assert_problem(
            load(&source("hud", &format!("target.trail_rate = {invalid}"))).unwrap_err(),
            hud::FILE,
            "target.trail_rate",
        );
    }
}

#[test]
fn t_hud_01_command_list_categories_indices_and_defaults() {
    let profile = load(&source(
        "hud",
        r#"
        cmd.categories = [{text='hud.fixture.first'}, {text='hud.fixture.second',tooltip='hud.fixture.tip'}]
        cmd.list = [{word='hud.fixture.one',action='none'},
            {word='hud.fixture.two',action='none',category=1,listed=false,prompt='always'},
            {word='hud.fixture.out',action='none',category=15}]
        "#,
    ))
    .unwrap();
    let categories = hud::command_categories(&profile);
    assert_eq!(categories[0].text, "hud.fixture.first");
    assert_eq!(categories[1].tooltip.as_deref(), Some("hud.fixture.tip"));
    let commands = hud::commands(&profile);
    assert_eq!(commands[0].category, 0);
    assert!(commands[0].listed);
    assert_eq!(commands[0].prompt, hud::Prompt::Never);
    assert_eq!(commands[1].prompt, hud::Prompt::Always);
    assert!(!commands[1].listed);
    assert_eq!(commands[2].category, 15);
    for category in ["-1", "16", "'hud.fixture.first'"] {
        assert!(
            load(&source(
                "hud",
                &format!("cmd.list=[{{word='hud.fixture.one',action='none',category={category}}}]")
            ))
            .is_err()
        );
    }
    let categories = "{text='hud.fixture.first'},".repeat(17);
    assert!(load(&source("hud", &format!("cmd.categories=[{categories}]"))).is_err());
}

#[test]
fn t_hud_01_ordered_search_paths_and_disabled_ids() {
    let profile = load(&source(
        "hud",
        r#"
        windows.hp_bar.search = ["", "outer/inner"]
        windows.hp_bar.ids = { "outer/inner/text_hp" = "outer/inner/label", text_mp = "" }
        windows.task_bar.search = []
        "#,
    ))
    .unwrap();
    assert_eq!(hud::WindowRole::HpBar.search(&profile), ["", "outer/inner"]);
    assert_eq!(hud::WindowRole::HpBar.control_id(&profile, "text_mp"), "");
    assert!(hud::WindowRole::TaskBar.search(&profile).is_empty());
    let too_deep = "child/".repeat(16);
    assert!(
        load(&source(
            "hud",
            &format!("windows.hp_bar.search=['{too_deep}child']")
        ))
        .is_err()
    );
}

#[test]
fn hud_002_loads_nation_remaps_and_validates_every_entry() {
    let schema = engine::engine_tables().unwrap();
    let nations = compile_with_schema(
        schema.get("nations").unwrap(),
        "nations.toml",
        b"[[row]]\nid=1\nname='nations.fixture'\n[[row]]\nid=255\nname='nations.fixture'",
        &NoResolver,
        &Default::default(),
    )
    .unwrap();
    let names = strings::parse_source("en", "nations", b"'nations.fixture'='Practice Nation'").unwrap();
    let with_hud = |contents: &str| {
        source("hud", contents)
            .with(cs_profile::compiled_table_id("nations"), nations.bytes.clone())
            .with("strings/en/nations.csstr", strings::write(&names).unwrap())
    };
    let profile = load(&with_hud(
        r#"
[windows.hp_bar.ids]
text_hp = { 1 = 'fixture_hp', 255 = 'fixture_panel/fixture_label' }
text_mp = { 255 = '' }
text_level = 'fixture_level'
[windows.exit_menu.ids]
btn_exit = { 1 = 'fixture_exit' }
"#,
    ))
    .unwrap();
    let role = hud::WindowRole::HpBar;
    assert_eq!(role.control_id(&profile, "Text_HP"), "fixture_hp");
    assert_eq!(
        role.control_id_for_nation(&profile, "Text_HP", 255),
        "fixture_panel/fixture_label"
    );
    assert_eq!(role.control_id_for_nation(&profile, "text_mp", 1), "text_mp");
    assert_eq!(role.control_id_for_nation(&profile, "text_mp", 255), "");
    assert_eq!(
        role.control_id_for_nation(&profile, "text_level", 255),
        "fixture_level"
    );
    assert_eq!(engine::ui::exit_menu_paths(&profile)[1], "fixture_exit");

    let too_deep = format!("{}fixture_label", "panel/".repeat(16));
    let too_many = (1..=9)
        .map(|id| format!("{id} = 'fixture_hp'"))
        .collect::<Vec<_>>()
        .join(", ");
    for (value, key, detail) in [
        ("1", "windows.hp_bar.ids", "a string"),
        ("{ 0 = 'fixture_hp' }", "windows.hp_bar.ids", "0"),
        ("{ 256 = 'fixture_hp' }", "windows.hp_bar.ids", "256"),
        ("{ '01' = 'fixture_hp' }", "windows.hp_bar.ids", "01"),
        ("{ 1 = false }", "windows.hp_bar.ids", "1"),
        (
            "{ 2 = 'fixture_hp' }",
            "windows.hp_bar.ids.text_hp.2",
            "unknown nation ID",
        ),
        (
            "{ 255 = 'panel//label' }",
            "windows.hp_bar.ids.text_hp.255",
            "invalid control path",
        ),
        (
            &format!("{{ 255 = '{too_deep}' }}"),
            "windows.hp_bar.ids.text_hp.255",
            "invalid control path",
        ),
        (&format!("{{ {too_many} }}"), "windows.hp_bar.ids", "9"),
    ] {
        let error = load(&with_hud(&format!("windows.hp_bar.ids.text_hp = {value}"))).unwrap_err();
        assert!(error.to_string().contains(detail), "{error}");
        assert_problem(error, hud::FILE, key);
    }
}

#[test]
fn t_ent_06_t_ent_14_binding_defaults_ranges_and_links() {
    let settings = r#"
        placeholder = "character"
        placeholder_character = "characters/test.cschr"
        weapon_kinds = [{ name = "tool", right = [0, 65535], left = [] }, { name = "none", right = [2] }, { name = "tool", left = [3] }]
        actions = [{ id = 65535, kinds = ["npc", "monster"], action = "test_wave", variant = 3, strike = true }]
        "#;
    let bindings = r#"
        [[binding]]
        kind = ["npc", "monster", "placeholder"]
        action = "test_wave"
        weapon = "tool"
        clips = [65535, "Wave"]
        choice = "random"
        blend = 10
        upper = true

        [[binding]]
        kind = ["player"]
        action = "idle"
        clips = [0]
        "#;
    let src = source("entities", settings)
        .with(entities::BINDINGS_FILE, bindings)
        .with("characters/test.cschr", "");
    let profile = load(&src).unwrap();
    assert_eq!(
        entities::EntitySettings::from_profile(&profile).placeholder,
        entities::Placeholder::Character
    );
    assert_eq!(
        entities::placeholder_character(&profile),
        Some("characters/test.cschr")
    );
    let weapons = entities::weapon_kinds(&profile);
    assert_eq!(
        weapons.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["tool", "none", "tool"]
    );
    assert_eq!(weapons[0].left, Some(vec![]));
    assert_eq!(weapons[1].right, Some(vec![2]));
    assert_eq!(weapons[2].right, None);
    assert_eq!(entities::actions(&profile)[0].variant, Some(3));
    assert!(entities::actions(&profile)[0].strike);
    let [wave, idle] = profile.animation_bindings() else {
        panic!("expected two bindings")
    };
    assert_eq!(wave.kind[2], entities::AnimationKind::Placeholder);
    assert_eq!(
        wave.clips,
        [
            entities::ClipReference::Index(65535),
            entities::ClipReference::Name("Wave".into())
        ]
    );
    assert_eq!(wave.choice, entities::ClipChoice::Random);
    assert_eq!(wave.blend, Some(10.0));
    assert!(wave.upper);
    assert_eq!(idle.weapon, "none");
    assert_eq!(idle.choice, entities::ClipChoice::First);
    assert_eq!(idle.looks, None);
    assert_eq!(idle.blend, None);
    assert!(!idle.upper);

    for (key, values) in [
        ("placeholder_character", "placeholder = 'character'"),
        (
            "placeholder_character",
            "placeholder_character = 'characters/missing.cschr'",
        ),
        (
            "weapon_kinds",
            "weapon_kinds = [{ name = 'tool', right = [65536] }]",
        ),
        ("weapon_kinds", "weapon_kinds = [{ name = 'UPPER' }]"),
        ("actions", "actions = [{ id = 65536, action = 'idle' }]"),
        (
            "actions",
            "actions = [{ id = 0, action = 'idle', kinds = ['placeholder'] }]",
        ),
        ("actions", "actions = [{ id = 0, action = 'bad action' }]"),
        ("actions", "actions = [{ id = 0, action = 'hit', variant = -1 }]"),
    ] {
        assert_problem(
            load(&source("entities", values)).unwrap_err(),
            entities::FILE,
            key,
        );
    }
    let base = "[[binding]]\nkind = ['npc']\naction = 'idle'\nclips = [0]\n";
    for (value, replacement) in [
        ("kind = ['npc']", "kind = []"),
        ("kind = ['npc']", "kind = ['structure']"),
        ("action = 'idle'", "action = 'not_builtin'"),
        ("action = 'idle'", "action = 'bad Action'"),
        ("clips = [0]", "clips = []"),
        ("clips = [0]", "clips = [65536]"),
        ("clips = [0]", "clips = ['']"),
        ("clips = [0]", "clips = [0]\nlooks = [12]"),
        ("clips = [0]", "clips = [0]\nlooks = [-1]"),
        ("clips = [0]", "clips = [0]\nweapon = 'unknown'"),
        ("clips = [0]", "clips = [0]\nblend = 10.01"),
        ("clips = [0]", "clips = [0]\nblend = nan"),
        ("clips = [0]", "clips = [0]\nchoice = 'round_robin'"),
        ("clips = [0]", "clips = [0]\nchoice = 'random'\nweights = [2, 3]"),
        ("clips = [0]", "clips = [0]\nchoice = 'random'\nweights = [0]"),
        ("clips = [0]", "clips = [0]\nweights = [1]"),
        ("clips = [0]", "clips = [0]\nupper = 2"),
        ("clips = [0]", "clips = [0]\nunexpected = true"),
    ] {
        let error = load(&source("", "").with(entities::BINDINGS_FILE, base.replace(value, replacement)))
            .unwrap_err();
        assert_problem(error, entities::BINDINGS_FILE, "binding[0]");
    }
    let over_limit = base.repeat(entities::MAX_BINDINGS + 1);
    assert_problem(
        load(&source("", "").with(entities::BINDINGS_FILE, over_limit)).unwrap_err(),
        entities::BINDINGS_FILE,
        "binding",
    );
    let deferred = source("", "")
        .with(entities::BINDINGS_FILE, format!("{base}looks = [12]"))
        .with_deferred_references();
    assert_eq!(
        load(&deferred).unwrap().animation_bindings()[0].looks,
        Some(vec![12])
    );
}

#[test]
fn t_ent_131_form_sit_effect_checks_the_effect_table() {
    let tables = engine::engine_tables().unwrap();
    let mut effects = TableBuilder::new(tables.get("effects").unwrap());
    assert!(effects.push_row(RowInput::new(()).with("id", 8_u32)));
    let bytes = effects.finish(&NoResolver).unwrap().bytes().to_vec();
    let package = source("entities", "form_sit_effect = 8").with("tables/effects.cstbl", bytes);
    assert_eq!(entities::form_sit_effect(&load(&package).unwrap()), Some(8));
    let invalid = package.with(entities::FILE, "form_sit_effect = 9");
    assert_problem(load(&invalid).unwrap_err(), entities::FILE, "form_sit_effect");
}

#[test]
fn t_hud_01_hud_199_strings_and_hud_005_tables() {
    let profile = load(&source("", "")).unwrap();
    let mut names = BTreeSet::new();
    let mut input = String::new();
    for id in hud::HudString::ALL {
        let spec = id.descriptor();
        assert!(names.insert(spec.id) && ids::is_valid_string_id(spec.id));
        let text = spec
            .placeholders
            .iter()
            .map(|name| format!("{{{name}}}"))
            .collect::<Vec<_>>()
            .join(" ");
        if !spec.optional {
            use std::fmt::Write;
            writeln!(input, "{:?} = {text:?}", spec.id).unwrap();
        }
    }
    assert_eq!(names.len(), 41);
    assert_eq!(hud::HudString::GmNpc.descriptor().placeholders, ["id", "type"]);
    let empty = Catalog::new("en").unwrap();
    assert_eq!(
        hud::HudString::RespawnPrompt
            .resolve(&profile, &empty, "fr")
            .unwrap()
            .text,
        "[hud.death.respawn_prompt]"
    );
    assert!(
        hud::HudString::CommandUnavailable
            .resolve(&profile, &empty, "fr")
            .is_none()
    );
    let mut catalog = Catalog::new("en").unwrap();
    let compiled =
        |text: &str| strings::write(&strings::parse_source("en", "hud", text.as_bytes()).unwrap()).unwrap();
    catalog.insert("strings/en/hud.csstr", compiled(&input)).unwrap();
    assert_eq!(
        hud::HudString::GmNpc
            .resolve(&profile, &catalog, "fr")
            .unwrap()
            .text,
        "{id} {type}"
    );
    input.push_str("\"hud.cmd.unavailable\" = \"Unavailable\"\n");
    catalog.insert("strings/en/hud.csstr", compiled(&input)).unwrap();
    assert_eq!(
        hud::HudString::CommandUnavailable
            .resolve(&profile, &catalog, "FR")
            .unwrap()
            .text,
        "Unavailable"
    );

    let schema = profile.tables().schema(hud::CHAT_FILTER).unwrap();
    let mut table = TableBuilder::new(schema);
    assert!(table.push_row(RowInput::new(()).with("word", "spoiler")));
    let source = source("", "").with(
        "tables/chat_filter.cstbl",
        table.finish(&NoResolver).unwrap().bytes(),
    );
    let blocked = hud::ChatFilter::bind(hud::open_chat_filter(&profile, &source).unwrap()).unwrap();
    assert_eq!(blocked.get("spoiler").unwrap().word, "spoiler");
    let mut bad = TableBuilder::new(schema);
    bad.push_row(RowInput::new(()).with("word", "a".repeat(65)));
    assert!(bad.finish(&NoResolver).is_err());

    let schema = profile.tables().schema(hud::NPC_SHOUTS).unwrap();
    let mut table = TableBuilder::new(schema);
    assert!(table.push_row(RowInput::new(()).with("type", 255u32).with("text", "test.call")));
    let source = source.with(
        "tables/npc_shouts.cstbl",
        table.finish(&NoResolver).unwrap().bytes(),
    );
    let shouts = hud::NpcShouts::bind(hud::open_npc_shouts(&profile, &source).unwrap()).unwrap();
    assert_eq!(shouts.get(255u32).unwrap().text, "test.call");
    let mut bad = TableBuilder::new(schema);
    bad.push_row(RowInput::new(()).with("type", 256u32).with("text", "test.call"));
    assert!(bad.finish(&NoResolver).is_err());
}

#[test]
fn t_hud_01_t_ent_14_complete_fixture_loads_with_typed_values() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/complete-profile");
    let schema: ProfileSchema = engine::profile_schema().unwrap();
    let tables: EngineTables = engine::engine_tables().unwrap();
    let profile =
        Profile::load_with_rule_exports(&FolderSource::new(fixture), &schema, &tables, |_, file, _| {
            Ok(vec![
                file.rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".luau")
                    .to_owned(),
            ])
        })
        .unwrap();
    assert_eq!(profile.manifest().unwrap().profile_api, cs_profile::PROFILE_API);
    let item_ui = engine::items_ui::Options::from_profile(&profile);
    assert_eq!(item_ui.hotkey_item_mode, engine::items_ui::ItemMode::UseSkill);
    assert!(profile.item_conditions().get(item_ui.shop_sell_confirm).is_some());
    for entry in schema.entries().filter(|e| {
        [
            "hud",
            "entities",
            "lod",
            "npc",
            "emote",
            "combat",
            "leash",
            "level",
            "quests_party",
            "regen",
            "respawn",
            "spawn",
            "stats",
            "wander",
        ]
        .contains(&e.group())
    }) {
        assert_eq!(
            profile.origin(&entry.name),
            Some(&Origin::File(entry.file())),
            "{}",
            entry.name
        );
    }
    assert_eq!(
        hud::WindowRole::Minimap.control_id(&profile, "scroll_alpha"),
        "alpha_slider"
    );
    assert_eq!(hud::HudSettings::buffs_per_row(&profile), 15);
    assert_eq!(hud::taskbar_buttons(&profile)[0].show_when, ["sitting"]);
    assert_eq!(hud::target_objects(&profile)[0].nation, None);
    assert_eq!(
        hud::neutral_types(&profile)[0].uses,
        [hud::RelationUse::Target, hud::RelationUse::Name]
    );
    assert_eq!(profile.animation_bindings().len(), 4);
    assert_eq!(
        entities::EntitySettings::from_profile(&profile).attack_speed,
        entities::AttackSpeed::Fit
    );
    assert_eq!(entities::ShadowSettings::from_profile(&profile).texture_size, 48);
    assert_eq!(entities::lod_crowding(&profile), [50]);
    assert_eq!(entities::lod_thresholds(&profile).unwrap().rows().len(), 2);
    assert_eq!(entities::npc_talk_action(&profile), 6);
    assert_eq!(entities::emote_allowed(&profile), [16]);
}

#[test]
fn t_ent_130_audit_movement_death_and_hud_keys() {
    use entities::{EntityKind, EntitySettings, NpcAttackWhileMoving, NpcPace};

    let defaults = load(&source("", "")).unwrap();
    let entity_defaults = EntitySettings::from_profile(&defaults);
    assert_eq!(entity_defaults.npc_pace, NpcPace::Reported);
    assert_eq!(
        entity_defaults.npc_attack_while_moving,
        NpcAttackWhileMoving::None
    );
    assert_eq!(entity_defaults.pace_factor, 0.85);
    assert_eq!(entity_defaults.pace_interval, 1.5);
    assert_eq!(entity_defaults.death_wait, 0.0);
    assert_eq!(
        entity_defaults.death_wait_kinds,
        vec![EntityKind::Player, EntityKind::Npc, EntityKind::Monster]
    );
    assert_eq!(entity_defaults.flicker_low, 1.0);
    assert!(!entity_defaults.corpse_players && !entity_defaults.corpse_from_death);
    assert!(!entity_defaults.respawn_clears_corpses && !entity_defaults.arrival_effect);
    let profile = load(&source(
        "entities",
        r#"
npc_pace = "distance"
npc_attack_while_moving = "whole"
pace_factor = 0.8
pace_interval = 1.25
death_wait = 2.0
death_wait_kinds = ["npc", "monster"]
death_styles = [{ weapons = ["none"], variant = 1, push = true, victims = ["npc"] }]
protected_flicker = 0.75
flicker_on = 0.25
flicker_off = 0.5
flicker_low = 0.5
respawn_clears_corpses = true
arrival_effect = true
corpse.players = true
corpse.from_death = true
"#,
    ))
    .unwrap();
    let settings = EntitySettings::from_profile(&profile);
    assert_eq!(settings.npc_pace, NpcPace::Distance);
    assert_eq!(settings.npc_attack_while_moving, NpcAttackWhileMoving::Whole);
    assert_eq!(
        settings.death_wait_kinds,
        vec![EntityKind::Npc, EntityKind::Monster]
    );
    assert_eq!(entities::death_styles(&profile)[0].victims, vec![EntityKind::Npc]);
    for (key, invalid) in [
        ("npc_pace", "'missing'"),
        ("pace_factor", "1.1"),
        ("pace_interval", "0.01"),
        ("npc_attack_while_moving", "'upper'"),
        ("death_wait", "11.0"),
        ("death_wait_kinds", "['item']"),
        ("protected_flicker", "-0.2"),
        ("flicker_on", "-1.0"),
        ("flicker_off", "11.0"),
        ("flicker_low", "2.0"),
    ] {
        let error = load(&source("entities", &format!("{key} = {invalid}"))).unwrap_err();
        assert_problem(error, entities::FILE, key);
    }
    let profile = load(&source(
        "hud",
        "plate.dead_players=true\ndeath.killed_by_strikes_only=true\nrespawn.scroll_zones_excluded=[14]",
    ))
    .unwrap();
    let settings = hud::HudSettings::from_profile(&profile);
    assert!(settings.plate_dead_players && settings.death_killed_by_strikes_only);
    assert_eq!(settings.respawn_scroll_zones_excluded, [14]);
}

#[test]
fn audit_text_style_defaults_partial_overrides_and_pass_settings() {
    use hud::{TextEffect, TextStyleRole, WorldTextPass};

    let defaults = load(&source("hud", "")).unwrap();
    let centre = TextStyleRole::Centre.style(&defaults);
    assert_eq!(
        (centre.role.as_str(), centre.size, centre.bold, centre.effect),
        ("notice", 20.0, true, TextEffect::Shadow)
    );
    assert_eq!(
        TextStyleRole::TargetName.style(&defaults).effect,
        TextEffect::Drop
    );
    for style in [
        TextStyleRole::PlateClan,
        TextStyleRole::PlateInfo,
        TextStyleRole::PlateReport,
    ] {
        let style = style.style(&defaults);
        assert_eq!(
            (style.role.as_str(), style.size, style.bold, style.effect),
            ("name_plate", 12.0, true, TextEffect::Shadow)
        );
    }
    assert_eq!(hud::names_exempt(&defaults), ["self"]);
    assert!(hud::names_keep(&defaults).is_empty());
    assert!(!hud::HudSettings::from_profile(&defaults).names_balloon_plate);
    assert_eq!(
        hud::HudSettings::from_profile(&defaults).world_text_pass,
        WorldTextPass::Overlay
    );
    assert_eq!(hud::banner_line_gap(&defaults), None);

    let changed = load(&source(
        "hud",
        r#"
centre.style = { size = 19.5 }
plate.report_style = { role = "marker", effect = "drop" }
names.exempt = ["npc"]
names.keep = ["party"]
names.balloon_plate = true
world_text.pass = "with_characters"
banner.line_gap = 50
"#,
    ))
    .unwrap();
    let centre = TextStyleRole::Centre.style(&changed);
    assert_eq!(
        (centre.role.as_str(), centre.size, centre.effect),
        ("ui", 19.5, TextEffect::None)
    );
    let report = TextStyleRole::PlateReport.style(&changed);
    assert_eq!(
        (report.role.as_str(), report.effect),
        ("marker", TextEffect::Drop)
    );
    assert_eq!(
        TextStyleRole::PlateTitle.style(&changed).effect,
        TextEffect::Shadow
    );
    assert_eq!(hud::names_exempt(&changed), ["npc"]);
    assert_eq!(hud::names_keep(&changed), ["party"]);
    assert!(hud::HudSettings::from_profile(&changed).names_balloon_plate);
    assert_eq!(
        hud::HudSettings::from_profile(&changed).world_text_pass,
        WorldTextPass::WithCharacters
    );
    assert_eq!(hud::banner_line_gap(&changed), Some(50.0));
}

#[test]
fn audit_ui_markup_and_shadow_policies_load_with_explicit_defaults() {
    use cs_formats::strings::markup::UnknownTags;
    use cs_profile::engine::ui;

    let defaults = load(&source("ui", "")).unwrap();
    assert_eq!(defaults.str(ui::UNKNOWN_MARKUP), Some("text"));
    assert_eq!(defaults.bool(ui::SHADOW_MULTILINE_REGULAR), Some(false));
    assert_eq!(defaults.float(ui::CARET_PERIOD), Some(0.4));
    let changed = load(&source(
        "ui",
        r#"
markup.unknown = "hide"
text.shadow_multiline_regular = true
caret_period = 0.3
"#,
    ))
    .unwrap();
    assert_eq!(ui::unknown_markup(&changed), UnknownTags::Hide);
    assert_eq!(changed.bool(ui::SHADOW_MULTILINE_REGULAR), Some(true));
    assert_eq!(changed.float(ui::CARET_PERIOD), Some(0.3));
    assert!(load(&source("ui", "markup.unknown = 'skip'")).is_err());
}

#[test]
fn audit_level_tip_points_and_party_and_familiar_effect_keys() {
    use hud::TextEffect;
    let defaults = load(&source("", "")).unwrap();
    assert_eq!(defaults.str("blc.tips.role"), Some("banner"));
    assert_eq!(defaults.float("blc.tips.title_size"), Some(28.0));
    assert_eq!(defaults.float("blc.tips.line_size"), Some(18.0));
    // Q-2020: the tips' HUD-004 effect defaults to `none`.
    assert_eq!(
        TextEffect::from_profile(&defaults, "blc.tips.effect"),
        TextEffect::None
    );
    assert_eq!(defaults.str("nqp.party.name_effect"), Some("none"));
    assert_eq!(defaults.str("fam.bar.count_effect"), Some("none"));
    assert!(engine::familiar_profile::state_text_effects(&defaults).is_empty());

    let tips = load(&source(
        "boards_ui",
        r#"
blc.tips.role = "small_notice"
blc.tips.title_size = 31.5
blc.tips.line_size = 1
blc.tips.effect = "outline"
"#,
    ))
    .unwrap();
    assert_eq!(tips.str("blc.tips.role"), Some("small_notice"));
    assert_eq!(
        TextEffect::from_profile(&tips, "blc.tips.effect"),
        TextEffect::Outline
    );
    assert_eq!(tips.float("blc.tips.title_size"), Some(31.5));
    assert_eq!(tips.float("blc.tips.line_size"), Some(1.0));
    for invalid in [
        "blc.tips.title_size = 0.9",
        "blc.tips.line_size = 96.1",
        "blc.tips.font = 'old'",
        "blc.tips.effect = 'glow'",
    ] {
        assert!(load(&source("boards_ui", invalid)).is_err(), "{invalid}");
    }

    let party = load(&source("quests_party_ui", "nqp.party.name_effect = 'drop'")).unwrap();
    assert_eq!(
        TextEffect::from_profile(&party, "nqp.party.name_effect"),
        TextEffect::Drop
    );
    let familiar = load(&source(
        "companions_ui",
        r#"
fam.bar.count_effect = "drop"
fam.state.text_effects = [
    { controls = ["txt_hp", "txt_mp"], effect = "drop" },
    { controls = ["txt_hp"], effect = "outline" },
]
"#,
    ))
    .unwrap();
    let effects = engine::familiar_profile::state_text_effects(&familiar);
    assert_eq!(effects[0].controls, ["txt_hp", "txt_mp"]);
    assert_eq!(effects[0].effect, TextEffect::Drop);
    assert_eq!(effects[1].effect, TextEffect::Outline);
    assert_eq!(
        TextEffect::from_profile(&familiar, "fam.bar.count_effect"),
        TextEffect::Drop
    );
}
