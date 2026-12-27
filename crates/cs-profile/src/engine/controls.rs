//! Input bindings and control defaults (INP-031, INP-072, INP-160 to INP-162).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::registry::WindowRegistry;
use cs_formats::table::{ColumnDef, FloatType, IntType, ScalarType};
use toml::{Table, Value};

use crate::Problem;
use crate::load::{Resolved, walk};

use super::front::{Check, Checked, declare, key_error, list_column, parse_document};
use crate::{DeclareError, EngineTables, Entry, LoadError, Profile, ProfileSchema, RegisterError, ValueType};

pub const CONTROLS_FILE: &str = "profile/controls/controls.toml";
pub const BINDINGS_FILE: &str = "profile/controls/bindings.toml";
pub const MESSAGES_FILE: &str = "profile/controls/messages.toml";
pub const VIEW_KINDS: &[&str] = &["behind", "first_person", "front", "orbit"];
pub const TARGET_ACTIONS: &[&str] = &[
    "target_nearest_enemy",
    "target_nearest_party",
    "target_nearest_npc",
    "target_next_party",
];
pub const TARGET_RADIUS_SHARE: &str = "targeting.radius_share";
pub const DEFAULT_ATTACK_INTERVAL: &str = "targeting.default_attack_interval";

#[allow(
    clippy::approx_constant,
    reason = "INP-160 specifies the decimal rates as written"
)]
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::binding(
        "targeting.miss_clears",
        ValueType::list(ValueType::enumeration(TARGET_ACTIONS), 0, 4),
        Vec::<String>::new(),
        "Target actions that clear the selection when no candidate is found.",
    ))?;
    schema.register(Entry::constant(
        TARGET_RADIUS_SHARE,
        ValueType::float(0.0, 1.0),
        0.5,
        "Share of the combined radii used to measure client attack reach.",
    ))?;
    schema.register(Entry::constant(
        DEFAULT_ATTACK_INTERVAL,
        ValueType::float(0.1, 60.0),
        1.5,
        "Local attack interval in seconds without a weapon interval.",
    ))?;
    for (key, min, max, default) in [
        ("controls.reference_fps", 10.0, 240.0, 60.0),
        ("controls.battle_time", 0.0, 600.0, 10.0),
        ("controls.mouse_gain", 0.00001, 0.1, 0.0010472),
        ("controls.edge_turn_rate", 0.0, 20.0, 2.0),
        ("controls.edge_pitch_rate", 0.0, 20.0, 1.0),
        ("controls.half_turn_rate", 0.1, 100.0, 6.2832),
        ("controls.marker_feet_time", 0.0, 60.0, 2.0),
        ("controls.attack_facing_dot", -1.0, 1.0, -1.0),
        ("character.default_radius", 0.01, 100.0, 1.0),
        ("character.default_height", 0.01, 100.0, 1.8),
        ("interact.object_factor", 0.0, 1000.0, 2.0),
        ("interact.npc_factor", 0.0, 1000.0, 6.0),
        ("interact.npc_max", 0.0, 1000.0, 9.5),
        ("aim.circle_rate", -20.0, 20.0, 0.8727),
        ("aim.circle_growth", 0.01, 100.0, 1.0),
        ("move.walk_speed", 0.0, 100.0, 1.5),
        ("move.run_speed", 0.0, 100.0, 4.5),
        ("move.back_speed", 0.0, 100.0, 1.5),
        ("move.gm_turbo", 1.0, 100.0, 10.0),
        ("move.smooth_turn_rate", 0.01, 100.0, 4.7124),
        ("move.key_turn_rate", 0.01, 100.0, 1.0472),
        ("move.click_min", 0.0, 100.0, 1.5),
        ("move.arrive", 0.0, 100.0, 0.5),
        ("move.click_hold_delay", 0.0, 5.0, 0.1),
        ("move.block_range", 0.0, 1000.0, 32.0),
        ("move.block_factor", 0.0, 10.0, 0.4),
        ("move.platform_steep", 0.0, 1.0, 0.4),
        ("move.platform_range", 0.0, 1000.0, 40.0),
        ("move.probe_lead", 0.0, 1.0, 0.0016667),
        ("move.surface_search", 0.0, 10.0, 0.5),
        ("move.step_up", 0.0, 10.0, 0.25),
        ("move.indoor.probe_height", 0.0, 10.0, 0.6),
        ("move.indoor.step_up", 0.0, 10.0, 0.6),
        ("move.indoor.step_down", 0.0, 10.0, 1.2),
        ("move.slide_min", 0.0, 1.0, 0.1),
        ("move.gravity", 0.1, 10000.0, 588.0),
        ("move.report_interval", 0.05, 2.0, 0.1),
        ("move.turn_report_min", 0.0, 1.0, 0.01),
        ("move.turn_report_interval", 0.05, 10.0, 0.2),
        ("camera.look_height", 0.0, 2.0, 0.8),
        ("camera.behind.distance", 0.0, 100.0, 2.0),
        ("camera.front.distance", 0.0, 100.0, 2.0),
        ("camera.first_person.drop", 0.0, 10.0, 0.1),
        ("camera.pitch_min", -1.55, 1.55, -0.8727),
        ("camera.pitch_max", -1.55, 1.55, 1.2217),
        ("camera.orbit.pitch_min", -1.55, 1.55, 0.1745),
        ("camera.orbit.pitch_max", -1.55, 1.55, 1.2217),
        ("camera.orbit.pitch_start", -1.55, 1.55, 0.4363),
        (
            "camera.orbit.start_yaw",
            -std::f64::consts::PI,
            std::f64::consts::PI,
            0.0,
        ),
        ("camera.orbit.key_pitch_rate", 0.0, 20.0, 0.7854),
        ("camera.zoom_min", 0.01, 1000.0, 0.4),
        ("camera.zoom_max", 0.01, 1000.0, 1.6),
        ("camera.orbit.distance_min", 0.0, 1000.0, 2.0),
        ("camera.orbit.distance_max", 0.0, 1000.0, 10.0),
        ("camera.orbit.distance_start", 0.0, 1000.0, 7.0),
        ("camera.orbit.zoom_metres", 0.0, 1000.0, 4.0),
        ("camera.wheel_step", 0.0, 100.0, 0.1),
        ("camera.free.max", 1.0, 10000.0, 200.0),
        ("camera.orbit.form_end_rate", 0.0, 1000.0, 14.0),
        ("camera.orbit.form_end_below", 0.0, 1000.0, 10.0),
        ("camera.orbit.form_end_rest", 0.0, 1000.0, 9.0),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::float(min, max),
            default,
            &description(key),
        ))?;
    }
    for (key, min, max, default) in [
        ("controls.gm_level", 1, 3, 1),
        ("controls.edge_px", 0, 16, 1),
        ("hotkeys.pages", 1, 16, 8),
        ("hotkeys.slots", 1, 12, 8),
        ("hotkeys.layouts", 1, 4, 2),
        ("aim.circle_count", 0, 32, 8),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::int(min, max),
            default,
            &description(key),
        ))?;
    }
    for (key, default) in [
        ("controls.stock_frame_scaling", false),
        ("controls.close_opens_exit_menu", true),
        ("controls.rebinding", true),
        ("controls.edge_turn_alive", true),
        ("controls.turn_factor_always", false),
        ("controls.chat_escape_closes", false),
        ("controls.chase_after_swing", false),
        ("controls.attack_stop_on_loss", false),
        ("hotkeys.shared_slots", false),
        ("hotkeys.drag_keep_offset", false),
        ("move.run_on_enter", true),
        ("move.view_change_auto_run", true),
        ("move.auto_run_stays_after_block", false),
        ("camera.first_person.draw_self", true),
    ] {
        schema.register(Entry::switch(key, ValueType::Bool, default, &description(key)))?;
    }
    for (key, values, default) in [
        ("controls.focus_loss_exit", &["never", "fullscreen"][..], "never"),
        ("controls.drag_motion", &["cursor", "raw"], "raw"),
        ("pick.coarse_order", &["npcs_first", "distance"], "npcs_first"),
        ("move.click_direction", &["screen", "ground"], "screen"),
        ("move.block_players", &["hostile", "all", "none"], "hostile"),
        ("move.slide", &["none", "along"], "none"),
        ("camera.start_view", VIEW_KINDS, "orbit"),
    ] {
        schema.register(Entry::switch(
            key,
            ValueType::enumeration(values),
            default,
            &description(key),
        ))?;
    }
    for key in WINDOW_LISTS {
        schema.register(Entry::binding(
            key,
            ValueType::list(ValueType::string(64), 0, 16),
            Vec::<String>::new(),
            &description(key),
        ))?;
    }
    for (key, max) in [
        ("targeting.nearest_npc_exclude", 255),
        ("move.npc_always_collide", i64::from(u32::MAX)),
        ("move.npc_never_collide", i64::from(u32::MAX)),
        ("move.platform_zones", i64::from(u16::MAX)),
        ("move.indoor.zones", i64::from(u16::MAX)),
    ] {
        schema.register(Entry::binding(
            key,
            ValueType::list(ValueType::int(0, max), 0, 256),
            Vec::<i64>::new(),
            &description(key),
        ))?;
    }
    for key in ["controls.move_marker", "aim.circle_effect"] {
        schema.register(Entry::binding(
            key,
            ValueType::int(0, i64::from(u32::MAX)),
            0,
            &description(key),
        ))?;
    }
    schema.register(Entry::constant(
        "controls.free_rates",
        ValueType::list(ValueType::float(0.0, 1000.0), 3, 3),
        vec![30.0, 6.0, 30.0],
        "Free camera movement, turn and zoom rates per second.",
    ))?;
    schema.register(Entry::constant(
        "camera.views",
        ValueType::list(ValueType::enumeration(VIEW_KINDS), 1, 4),
        VIEW_KINDS.to_vec(),
        "Ordered cycle of camera views.",
    ))?;
    schema.register(Entry::constant(
        "camera.click_to_move",
        ValueType::list(ValueType::enumeration(VIEW_KINDS), 0, 4),
        vec!["orbit"],
        "Views that allow click to move.",
    ))?;
    Ok(())
}

pub fn targeting_miss_clears(profile: &Profile) -> impl Iterator<Item = &str> {
    profile
        .list("targeting.miss_clears")
        .unwrap_or_default()
        .iter()
        .filter_map(|value| match value {
            crate::ProfileValue::Str(action) => Some(action.as_str()),
            _ => None,
        })
}

fn description(key: &str) -> String {
    if key == "controls.mouse_gain" {
        "Right-drag gain in radians per unit of the selected motion source.".into()
    } else {
        key.replace(['.', '_'], " ")
    }
}

const VALUE_GROUPS: &[&str] = &[
    "controls",
    "character",
    "hotkeys",
    "pick",
    "targeting",
    "interact",
    "aim",
    "move",
    "camera",
    "screenshot",
];

const WINDOW_LISTS: &[&str] = &[
    "controls.blocking_windows",
    "controls.hide_all_blocked_by",
    "hotkeys.blocking_windows",
    "screenshot.blocked_windows",
];

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    use IntType::{U8, U16, U32};
    let int = |name, ty| ColumnDef::scalar(name, ScalarType::int(ty));
    let float = |name, min, max| {
        ColumnDef::scalar(
            name,
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(min),
                max: Some(max),
            },
        )
    };
    let flag = |name| ColumnDef::scalar(name, ScalarType::Bool).with_default(false);
    declare(
        tables,
        "forms",
        vec![
            int("id", U32).key(),
            ColumnDef::scalar(
                "look",
                ScalarType::Ref {
                    table: "looks".into(),
                    key_type: cs_formats::table::KeyType::U32,
                },
            )
            .nullable(),
            float("speed", 0.0, 50.0).with_default(0.0),
            float("camera_max", 0.0, 1000.0).with_default(0.0),
            float("turn_probe", 0.0, 4.0).with_default(0.0),
            flag("move_locked"),
            flag("turn_locked"),
            flag("ignore_characters"),
            flag("platform"),
            list_column("disabled", ScalarType::String { max_len: 64 }, 16)
                .with_default(Vec::<String>::new()),
            float("scale", 0.1, 10.0).with_default(1.0),
            float("grow_from", 0.0, 10.0).with_default(1.0),
            float("grow_rate", 0.0, f64::from(f32::MAX)).with_default(0.0),
            ColumnDef::scalar(
                "skill_mode",
                ScalarType::Enum {
                    values: vec!["all".into(), "listed".into()],
                },
            )
            .with_default("all"),
            flag("keep_animations"),
            flag("siege"),
            int("right_hand", U32).nullable(),
            int("left_hand", U32).nullable(),
            flag("uninterruptible"),
            flag("clears_statuses"),
            list_column("classes", ScalarType::int(U16), 64).with_default(Vec::<u16>::new()),
            int("nation", U8).with_default(0u8),
        ],
    )
}

// W3C UI Events KeyboardEvent code Values, §3 (2025 Recommendation).
const KEY_CODES: &[&str] = &[
    "Abort",
    "Again",
    "AltLeft",
    "AltRight",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "AudioVolumeDown",
    "AudioVolumeMute",
    "AudioVolumeUp",
    "Backquote",
    "Backslash",
    "Backspace",
    "BracketLeft",
    "BracketRight",
    "BrowserBack",
    "BrowserFavorites",
    "BrowserForward",
    "BrowserHome",
    "BrowserRefresh",
    "BrowserSearch",
    "BrowserStop",
    "CapsLock",
    "Comma",
    "ContextMenu",
    "ControlLeft",
    "ControlRight",
    "Convert",
    "Copy",
    "Cut",
    "Delete",
    "Eject",
    "End",
    "Enter",
    "Equal",
    "Escape",
    "Find",
    "Fn",
    "FnLock",
    "Help",
    "Hiragana",
    "Home",
    "Hyper",
    "Insert",
    "IntlBackslash",
    "IntlRo",
    "IntlYen",
    "KanaMode",
    "Katakana",
    "Lang1",
    "Lang2",
    "Lang3",
    "Lang4",
    "Lang5",
    "LaunchApp1",
    "LaunchApp2",
    "LaunchMail",
    "MediaPlayPause",
    "MediaSelect",
    "MediaStop",
    "MediaTrackNext",
    "MediaTrackPrevious",
    "MetaLeft",
    "MetaRight",
    "Minus",
    "NonConvert",
    "NumLock",
    "NumpadAdd",
    "NumpadBackspace",
    "NumpadClear",
    "NumpadClearEntry",
    "NumpadComma",
    "NumpadDecimal",
    "NumpadDivide",
    "NumpadEnter",
    "NumpadEqual",
    "NumpadHash",
    "NumpadMemoryAdd",
    "NumpadMemoryClear",
    "NumpadMemoryRecall",
    "NumpadMemoryStore",
    "NumpadMemorySubtract",
    "NumpadMultiply",
    "NumpadParenLeft",
    "NumpadParenRight",
    "NumpadStar",
    "NumpadSubtract",
    "Open",
    "PageDown",
    "PageUp",
    "Paste",
    "Pause",
    "Period",
    "Power",
    "PrintScreen",
    "Props",
    "Quote",
    "Resume",
    "ScrollLock",
    "Select",
    "Semicolon",
    "ShiftLeft",
    "ShiftRight",
    "Slash",
    "Sleep",
    "Space",
    "Super",
    "Suspend",
    "Tab",
    "Turbo",
    "Undo",
    "Unidentified",
    "WakeUp",
];

pub fn is_key_code(code: &str) -> bool {
    KEY_CODES.binary_search(&code).is_ok()
        || code
            .strip_prefix("Key")
            .is_some_and(|key| matches!(key.as_bytes(), [b'A'..=b'Z']))
        || ["Digit", "Numpad"].iter().any(|prefix| {
            code.strip_prefix(prefix)
                .is_some_and(|key| matches!(key.as_bytes(), [b'0'..=b'9']))
        })
        || code.strip_prefix('F').and_then(canonical_number).is_some()
}

fn canonical_number(value: &str) -> Option<u16> {
    if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modifier {
    Shift,
    ShiftLeft,
    ShiftRight,
    Ctrl,
    ControlLeft,
    ControlRight,
    Alt,
    AltLeft,
    AltRight,
    Meta,
    MetaLeft,
    MetaRight,
}

impl Modifier {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shift => "Shift",
            Self::ShiftLeft => "ShiftLeft",
            Self::ShiftRight => "ShiftRight",
            Self::Ctrl => "Ctrl",
            Self::ControlLeft => "ControlLeft",
            Self::ControlRight => "ControlRight",
            Self::Alt => "Alt",
            Self::AltLeft => "AltLeft",
            Self::AltRight => "AltRight",
            Self::Meta => "Meta",
            Self::MetaLeft => "MetaLeft",
            Self::MetaRight => "MetaRight",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Shift" => Self::Shift,
            "ShiftLeft" => Self::ShiftLeft,
            "ShiftRight" => Self::ShiftRight,
            "Ctrl" => Self::Ctrl,
            "ControlLeft" => Self::ControlLeft,
            "ControlRight" => Self::ControlRight,
            "Alt" => Self::Alt,
            "AltLeft" => Self::AltLeft,
            "AltRight" => Self::AltRight,
            "Meta" => Self::Meta,
            "MetaLeft" => Self::MetaLeft,
            "MetaRight" => Self::MetaRight,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chord {
    pub key: String,
    /// Sorted so different orders of the same modifiers compare equal.
    pub modifiers: Vec<Modifier>,
}

impl Chord {
    pub fn parse(chord: &str) -> Result<Self, String> {
        let mut parts = chord.rsplit('+');
        let key = parts
            .next()
            .filter(|key| is_key_code(key))
            .ok_or_else(|| format!("unknown key code in {chord:?}"))?;
        let mut modifiers = BTreeSet::new();
        for part in parts {
            let modifier = Modifier::parse(part).ok_or_else(|| format!("unknown modifier {part:?}"))?;
            if !modifiers.insert(modifier) || part == key {
                return Err(format!("repeated modifier {part:?}"));
            }
        }
        Ok(Self {
            key: key.to_owned(),
            modifiers: modifiers.into_iter().collect(),
        })
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for modifier in &self.modifiers {
            write!(out, "{}+", modifier.name())?;
        }
        out.write_str(&self.key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Guarded,
    Always,
    EditFree,
}

impl Gate {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "guarded" => Self::Guarded,
            "always" => Self::Always,
            "edit_free" => Self::EditFree,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Press,
    Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    pub kind: ActionKind,
    pub gate: Gate,
}

use ActionKind::{Held, Press};
use Gate::{Always, EditFree, Guarded};

const ACTION_DEFAULTS: &[(&str, ActionKind, Gate, &[&str])] = &[
    ("move_forward", Held, Guarded, &["KeyW", "ArrowUp"]),
    ("move_back", Held, Guarded, &["KeyS", "ArrowDown"]),
    ("turn_left", Held, Guarded, &["KeyA", "ArrowLeft"]),
    ("turn_right", Held, Guarded, &["KeyD", "ArrowRight"]),
    ("auto_run", Press, Guarded, &["KeyE"]),
    ("toggle_run", Press, Guarded, &["KeyT"]),
    ("sit", Press, Guarded, &["KeyC"]),
    ("auto_attack", Press, Guarded, &["KeyR"]),
    ("target_nearest_enemy", Press, Guarded, &["KeyZ"]),
    ("target_nearest_party", Press, Guarded, &["KeyX"]),
    ("target_nearest_npc", Press, Guarded, &["KeyB"]),
    ("target_next_party", Press, Guarded, &["Tab"]),
    ("hotkey_page_prev", Press, Guarded, &["PageUp"]),
    ("hotkey_page_next", Press, Guarded, &["PageDown"]),
    ("next_view", Press, Always, &["F9"]),
    ("pitch_down", Held, EditFree, &["Home"]),
    ("pitch_up", Held, EditFree, &["End"]),
    ("hide_all", Press, Guarded, &["ShiftLeft+KeyC"]),
    ("hud.chat_focus", Press, Always, &["Enter", "NumpadEnter"]),
    ("chat_insert_target", Press, Always, &["F11"]),
    ("screenshot", Press, Always, &["NumpadSubtract"]),
    ("escape", Press, Always, &["Escape"]),
    ("gm_turbo", Held, Guarded, &["KeyQ"]),
    ("gm_cursor", Press, Guarded, &["ShiftLeft+KeyG"]),
    ("free_move_down", Held, Guarded, &["Numpad7"]),
    ("free_move_up", Held, Guarded, &["Numpad9"]),
    ("free_move_reset", Press, Guarded, &["Numpad8"]),
    ("free_turn_down", Held, Guarded, &["Numpad4"]),
    ("free_turn_up", Held, Guarded, &["Numpad6"]),
    ("free_turn_reset", Press, Guarded, &["Numpad5"]),
    ("free_zoom_down", Held, Guarded, &["Numpad1"]),
    ("free_zoom_up", Held, Guarded, &["Numpad3"]),
    ("free_zoom_reset", Press, Guarded, &["Numpad2"]),
    ("free_zoom_out", Held, Guarded, &["Numpad0"]),
    ("free_zoom_in", Held, Guarded, &["NumpadDecimal"]),
    ("stats_overlay", Press, Always, &["Ctrl+Shift+KeyF"]),
    ("stats_page", Press, Always, &["Ctrl+Shift+KeyP"]),
    ("trade", Press, Guarded, &[]),
    ("hud.chat_view", Press, Guarded, &[]),
    ("hud.info_view", Press, Guarded, &[]),
    ("hud.minimap", Press, Guarded, &[]),
    ("hud.names", Press, Guarded, &[]),
    ("hud.world_map", Press, Guarded, &[]),
    ("wkc.war_map", Press, Guarded, &[]),
    ("wkc.duel", Press, Guarded, &[]),
    ("wkc.arena.leave", Press, Guarded, &[]),
    ("wkc.report", Press, Guarded, &[]),
    ("wkc.report_list", Press, Guarded, &[]),
    ("wkc.question", Press, Guarded, &[]),
];

pub fn action(name: &str) -> Option<Action> {
    if let Some((_, kind, gate, _)) = ACTION_DEFAULTS.iter().find(|(key, ..)| *key == name) {
        return Some(Action {
            kind: *kind,
            gate: *gate,
        });
    }
    let (kind, gate) = match name.split_once(':') {
        Some(("hotkey", n)) if canonical_number(n).is_some_and(|n| n <= 12) => (Press, EditFree),
        Some(("hotkey_page", n)) if canonical_number(n).is_some_and(|n| n <= 16) => (Press, Always),
        Some(("familiar_bar", n)) if canonical_number(n).is_some_and(|n| n <= 16) => (Press, Guarded),
        Some(("window" | "window_open" | "window_keep", target)) if crate::is_valid_segment(target) => {
            (Press, Guarded)
        }
        Some(("social", target)) if SOCIAL_ACTIONS.contains(&target) => (Press, Guarded),
        // CSC-090 will supply the kind from rankings.windows when rankings are implemented.
        _ if name.strip_prefix("ranking.").is_some_and(crate::is_valid_segment) => (Press, Guarded),
        _ => return None,
    };
    Some(Action { kind, gate })
}

const SOCIAL_ACTIONS: &[&str] = &[
    "clan_create",
    "clan_invite",
    "clan_leave",
    "clan_disband",
    "clan_remove",
    "clan_appoint",
    "clan_notice",
    "clan_chat",
    "clan_war",
    "clan_battle",
    "clan_surrender",
    "alliance_invite",
    "alliance_remove",
    "alliance_leave",
    "friend_add",
    "block_add",
    "room_create",
    "symbol",
];

pub(crate) fn action_window(name: &str) -> Option<&str> {
    match name.split_once(':') {
        Some(("window" | "window_open" | "window_keep", target)) => Some(target),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub action: String,
    pub keys: Vec<Chord>,
    pub kind: ActionKind,
    pub gate: Gate,
    pub unless: Vec<Modifier>,
}

pub fn default_bindings() -> Vec<Binding> {
    let mut bindings: Vec<_> = ACTION_DEFAULTS
        .iter()
        .filter(|(_, _, _, keys)| !keys.is_empty())
        .map(|(action, kind, gate, keys)| Binding {
            action: (*action).to_owned(),
            keys: keys.iter().filter_map(|key| Chord::parse(key).ok()).collect(),
            kind: *kind,
            gate: *gate,
            unless: Vec::new(),
        })
        .collect();
    for n in 1..=8 {
        for (action, key, gate, unless) in [
            (format!("hotkey:{n}"), format!("Digit{n}"), EditFree, Vec::new()),
            (
                format!("hotkey_page:{n}"),
                format!("F{n}"),
                Always,
                vec![Modifier::Alt],
            ),
        ] {
            bindings.push(Binding {
                action,
                keys: vec![Chord {
                    key,
                    modifiers: Vec::new(),
                }],
                kind: Press,
                gate,
                unless,
            });
        }
    }
    bindings
}

/// Parses a complete replacement of the built-in bindings (INP-031).
pub fn parse_bindings(bytes: &[u8]) -> Result<Vec<Binding>, LoadError> {
    parse_document(BINDINGS_FILE, bytes)
        .and_then(|doc| bindings_from_document(&doc))
        .map_err(|problem| LoadError {
            problems: vec![*problem],
        })
}

pub(crate) fn bindings_from_document(doc: &Table) -> Checked<Vec<Binding>> {
    let root = Check::root(BINDINGS_FILE);
    root.fields(doc, &["bind"])?;
    let Some(bind) = doc.get("bind") else {
        return Ok(Vec::new());
    };
    let mut seen = BTreeSet::new();
    let rows = root.at("bind");
    rows.array(bind, 0, 256)?
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let at = rows.at(index);
            let row = at.table(row)?;
            at.fields(row, &["action", "keys", "gate", "unless"])?;
            let name = at.named(row, "action")?;
            let Action { kind, gate } =
                action(name).ok_or_else(|| at.at("action").error(format!("unknown action {name:?}")))?;
            at.at("action").require(seen.insert(name), "duplicate action")?;
            let keys = at.at("keys");
            let mut chords = BTreeSet::new();
            // An empty list leaves the action without a default key; the settings window still lists it, so the
            // player can give it one (Q-2360, crescentsiege#160).
            let keys = keys
                .array(at.get(row, "keys")?, 0, 4)?
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let key = keys.at(index);
                    let chord = Chord::parse(key.string(value)?).map_err(|message| key.error(message))?;
                    key.require(chords.insert(chord.clone()), "duplicate chord")?;
                    Ok(chord)
                })
                .collect::<Checked<Vec<_>>>()?;
            let gate = match row.get("gate") {
                Some(value) => Gate::parse(at.at("gate").string(value)?)
                    .ok_or_else(|| at.at("gate").error("unknown gate"))?,
                None => gate,
            };
            let mut unless = BTreeSet::new();
            if let Some(value) = row.get("unless") {
                let key = at.at("unless");
                for (i, value) in key.array(value, 0, 12)?.iter().enumerate() {
                    let item = key.at(i);
                    let modifier =
                        Modifier::parse(item.string(value)?).ok_or_else(|| item.error("unknown modifier"))?;
                    item.require(unless.insert(modifier), "duplicate modifier")?;
                }
            } else if name.starts_with("hotkey_page:") {
                unless.insert(Modifier::Alt);
            }
            Ok(Binding {
                action: name.to_owned(),
                keys,
                kind,
                gate,
                unless: unless.into_iter().collect(),
            })
        })
        .collect()
}

pub const MESSAGE_ROLES: &[(&str, &[&str])] = &[
    ("attack_start", &["name"]),
    ("attack_stop", &[]),
    ("attack_unreachable", &[]),
    ("too_far_npc", &[]),
    ("too_far_object", &[]),
    ("exit_in_battle", &[]),
    ("exit_countdown", &["seconds"]),
    ("exit_cancelled", &[]),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlMessage {
    pub text: String,
    pub colour: u32,
    pub arguments: &'static [&'static str],
}

/// Resolves a role's text binding. Unmapped roles use the engine string ID and white.
pub fn message(profile: &Profile, role: &str) -> Option<ControlMessage> {
    let (_, arguments) = MESSAGE_ROLES.iter().find(|(name, _)| *name == role)?;
    let row = profile
        .structured_file(MESSAGES_FILE)
        .and_then(|doc| doc.get(role));
    let text = row.and_then(|row| row.get("text")).and_then(Value::as_str);
    let colour = row
        .and_then(|row| row.get("colour"))
        .and_then(Value::as_integer)
        .and_then(|colour| u32::try_from(colour).ok())
        .unwrap_or(u32::MAX);
    Some(ControlMessage {
        text: text.map_or_else(|| format!("controls.{role}"), str::to_owned),
        colour,
        arguments,
    })
}

/// Message overrides are keyed by role. The catalogue supplies the default argument list.
pub(crate) fn validate_messages(doc: &Table) -> Checked<()> {
    let root = Check::root(MESSAGES_FILE);
    for (role, value) in doc {
        let at = root.at(role);
        let Some((_, expected)) = MESSAGE_ROLES.iter().find(|(name, _)| name == role) else {
            return Err(at.error("unknown controls message role"));
        };
        let row = at.table(value)?;
        at.fields(row, &["text", "colour", "args"])?;
        at.at("text").text(at.get(row, "text")?)?;
        if let Some(value) = row.get("colour") {
            at.at("colour").int(value, 0, i64::from(u32::MAX))?;
        }
        if let Some(value) = row.get("args") {
            let key = at.at("args");
            let names = key
                .array(value, expected.len(), expected.len())?
                .iter()
                .map(|value| key.string(value))
                .collect::<Result<BTreeSet<_>, _>>()?;
            key.require(
                expected.iter().all(|name| names.contains(name)),
                "arguments do not match the role",
            )?;
        }
    }
    Ok(())
}

pub(crate) fn load_values(
    schema: &ProfileSchema,
    doc: &Table,
    values: &mut BTreeMap<String, Resolved>,
    problems: &mut Vec<Problem>,
) {
    let mut scalar = doc.clone();
    if let Some(confirm) = scalar
        .get_mut("interact")
        .and_then(toml::Value::as_table_mut)
        .and_then(|row| row.remove("confirm"))
        && let Err(problem) = validate_confirm(&confirm)
    {
        problems.push(*problem);
    }
    for group in VALUE_GROUPS {
        if let Some(value) = scalar.remove(*group) {
            if let Some(table) = value.as_table() {
                walk(schema, CONTROLS_FILE, group, Some(group), table, values, problems);
            } else {
                problems.push(key_error(CONTROLS_FILE, group, "expected a controls group"));
            }
        }
    }
    walk(schema, CONTROLS_FILE, "controls", None, &scalar, values, problems);
}

fn validate_confirm(value: &Value) -> Checked<()> {
    let root = Check::root(CONTROLS_FILE).at("interact.confirm");
    for (index, entry) in root.array(value, 0, 64)?.iter().enumerate() {
        let at = root.at(index);
        let row = at.table(entry)?;
        at.fields(row, &["types", "text"])?;
        let types = at.at("types");
        for (index, value) in types.array(at.get(row, "types")?, 1, 256)?.iter().enumerate() {
            types.at(index).int(value, 0, 255)?;
        }
        at.at("text").text(at.get(row, "text")?)?;
    }
    Ok(())
}

pub(crate) fn validate_values(profile: &Profile, windows: &WindowRegistry) -> Checked<()> {
    let value_key = |key: &str| {
        let file = match profile.origin(key) {
            Some(crate::Origin::File(file)) => file.as_str(),
            _ => CONTROLS_FILE,
        };
        Check::root(file).at(if file == CONTROLS_FILE {
            key
        } else {
            key.split_once('.').map_or(key, |(_, key)| key)
        })
    };
    for key in WINDOW_LISTS {
        for (index, window) in profile.list(key).unwrap_or_default().iter().enumerate() {
            if let crate::ProfileValue::Str(window) = window {
                value_key(key).at(index).require(
                    windows.contains_key(window),
                    &format!("unknown window {window:?}"),
                )?;
            }
        }
    }
    if let Some(views) = profile.list("camera.views") {
        let names: BTreeSet<_> = views
            .iter()
            .filter_map(|value| match value {
                crate::ProfileValue::Str(view) => Some(view.as_str()),
                _ => None,
            })
            .collect();
        value_key("camera.views").require(names.len() == views.len(), "a view may occur only once")?;
        if let Some(start) = profile.str("camera.start_view") {
            value_key("camera.start_view")
                .require(names.contains(start), "start view must be in camera.views")?;
        }
    }
    for (low, high, start) in [
        ("camera.pitch_min", "camera.pitch_max", None),
        ("camera.zoom_min", "camera.zoom_max", None),
        (
            "camera.orbit.pitch_min",
            "camera.orbit.pitch_max",
            Some("camera.orbit.pitch_start"),
        ),
        (
            "camera.orbit.distance_min",
            "camera.orbit.distance_max",
            Some("camera.orbit.distance_start"),
        ),
    ] {
        if let (Some(min), Some(max)) = (profile.float(low), profile.float(high)) {
            value_key(high).require(min <= max, "maximum is below the minimum")?;
            if let Some((start, n)) = start.and_then(|key| profile.float(key).map(|n| (key, n))) {
                value_key(start).require((min..=max).contains(&n), "starting value is outside the range")?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MANIFEST_ID, MemorySource, engine};

    fn load(file: &str, contents: &str) -> Result<Profile, LoadError> {
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with(file, contents);
        Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
    }

    #[test]
    fn t_inp_03_binding_file_replaces_defaults_and_refuses_unknown_names() {
        let profile = load(
            BINDINGS_FILE,
            "[[bind]]\naction='hide_all'\nkeys=['ShiftLeft+NumpadMemoryRecall']\nunless=['Ctrl']",
        )
        .unwrap();
        let bindings = profile.front_data().bindings.as_ref().unwrap();
        assert_eq!(bindings.len(), 1);
        let binding = &bindings[0];
        assert_eq!(binding.keys[0].key, "NumpadMemoryRecall");
        assert_eq!(binding.keys[0].modifiers, [Modifier::ShiftLeft]);
        assert_eq!(binding.unless, [Modifier::Ctrl]);
        assert_eq!(
            load(BINDINGS_FILE, "").unwrap().front_data().bindings,
            Some(Vec::new())
        );
        assert_eq!(Chord::parse("ShiftLeft").unwrap().modifiers.len(), 0);

        for (action, keys, unless, key) in [
            ("unknown", "KeyW", "Alt", "bind.0.action"),
            ("hide_all", "Key1", "Alt", "bind.0.keys.0"),
            ("hide_all", "SuperLeft+KeyC", "Alt", "bind.0.keys.0"),
            ("hide_all", "KeyC", "CapsLock", "bind.0.unless.0"),
            ("window:unknown", "KeyC", "Alt", "bind.0.action"),
        ] {
            let doc = format!("[[bind]]\naction='{action}'\nkeys=['{keys}']\nunless=['{unless}']");
            let error = load(BINDINGS_FILE, &doc).unwrap_err();
            assert_eq!(error.problems[0].file, BINDINGS_FILE);
            assert_eq!(error.problems[0].key.as_deref(), Some(key));
        }
    }

    // HUD-006: the six HUD actions are bindable, and the profile's bindings file binds keys to them.
    #[test]
    fn hud_006_bindings_accept_every_hud_action() {
        const ACTIONS: [&str; 6] = [
            "hud.chat_focus",
            "hud.chat_view",
            "hud.info_view",
            "hud.minimap",
            "hud.names",
            "hud.world_map",
        ];
        let doc: String = ACTIONS
            .iter()
            .zip(["F1", "F2", "F3", "F4", "F5", "F6"])
            .map(|(action, key)| format!("[[bind]]\naction='{action}'\nkeys=['{key}']\n"))
            .collect();
        let profile = load(BINDINGS_FILE, &doc).unwrap();
        let bindings = profile.front_data().bindings.as_ref().unwrap();
        assert_eq!(
            bindings
                .iter()
                .map(|binding| binding.action.as_str())
                .collect::<Vec<_>>(),
            ACTIONS
        );
        assert!(bindings.iter().all(|binding| binding.keys.len() == 1));
    }

    /// INP-031 (Q-2360, crescentsiege#160): a binding may have no keys, which leaves the action without a default
    /// key but keeps it in the settings window's list with an empty key list; five keys or a repeated chord are
    /// still refused.
    #[test]
    fn inp_031_a_binding_may_have_no_keys_but_not_five_or_a_repeated_chord() {
        let profile = load(
            BINDINGS_FILE,
            "[[bind]]\naction='hud.chat_view'\nkeys=[]\n[[bind]]\naction='hotkey:9'\nkeys=['Digit9']",
        )
        .unwrap();
        let bindings = profile.front_data().bindings.as_ref().unwrap();
        assert_eq!(
            bindings
                .iter()
                .map(|binding| (binding.action.as_str(), binding.keys.len()))
                .collect::<Vec<_>>(),
            [("hud.chat_view", 0), ("hotkey:9", 1)]
        );
        let schema = crate::settings_schema::schema(&profile);
        let listed = schema["input.bindings"].default.as_ref().unwrap();
        assert_eq!(listed.get("hud.chat_view"), Some(&toml::Value::Array(Vec::new())));
        assert_eq!(listed.as_table().unwrap().len(), 2);

        for (keys, key, message) in [
            ("'KeyA', 'KeyB', 'KeyC', 'KeyD', 'KeyE'", "bind.0.keys", "0 to 4"),
            ("'KeyA', 'Ctrl+KeyB', 'KeyA'", "bind.0.keys.2", "duplicate chord"),
        ] {
            let doc = format!("[[bind]]\naction='hud.chat_view'\nkeys=[{keys}]");
            let error = load(BINDINGS_FILE, &doc).unwrap_err();
            let problem = &error.problems[0];
            assert_eq!(problem.file, BINDINGS_FILE, "{doc}");
            assert_eq!(problem.key.as_deref(), Some(key), "{doc}");
            assert!(problem.to_string().contains(message), "{problem}");
        }
    }

    #[test]
    fn t_inp_15_control_ranges_and_references() {
        let profile = load(CONTROLS_FILE, "").unwrap();
        assert_eq!(profile.float("controls.reference_fps"), Some(60.0));
        assert_eq!(profile.str("camera.start_view"), Some("orbit"));
        assert!(profile.tables().schema("forms").is_some());
        assert_eq!(
            message(&profile, "attack_start"),
            Some(ControlMessage {
                text: "controls.attack_start".to_owned(),
                colour: u32::MAX,
                arguments: &["name"],
            })
        );
        for (file, doc, key) in [
            (
                CONTROLS_FILE,
                "[controls]\nreference_fps=9",
                "controls.reference_fps",
            ),
            (
                CONTROLS_FILE,
                "[controls]\nblocking_windows=['missing']",
                "controls.blocking_windows.0",
            ),
            (
                CONTROLS_FILE,
                "[controls]\nmove_marker=4312",
                "controls.move_marker",
            ),
            (CONTROLS_FILE, "[camera]\nviews=['behind']", "camera.start_view"),
            (
                CONTROLS_FILE,
                "[move]\nplatform_zones=[2]",
                "move.platform_zones.0",
            ),
            (
                CONTROLS_FILE,
                "[interact]\nconfirm=[{types=[5],text='text.missing'}]",
                "interact.confirm.0.text",
            ),
            (
                MESSAGES_FILE,
                "[attack_start]\ntext='controls.attack_start'\nargs=['seconds']",
                "attack_start.args",
            ),
            (
                MESSAGES_FILE,
                "[attack_start]\ntext='text.missing'",
                "attack_start.text",
            ),
        ] {
            let error = load(file, doc).unwrap_err();
            assert_eq!(error.problems[0].file, file);
            assert_eq!(error.problems[0].key.as_deref(), Some(key), "{error}");
        }
    }
}
