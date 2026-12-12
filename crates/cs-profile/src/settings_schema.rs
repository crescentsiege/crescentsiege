//! SET-001 declarations and the shared value checks for SET-040 and the settings store.

use std::collections::BTreeMap;

use crate::engine::{audio, controls, ui};
use crate::{Entry, Profile, ProfileSchema, RegisterError, ValueType};
use toml::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Realm,
    Account,
    Character,
    Session,
}

impl Scope {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "realm" => Self::Realm,
            "account" => Self::Account,
            "character" => Self::Character,
            "session" => Self::Session,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    Frame,
    Confirm,
    Reload,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integer {
    U8,
    U16,
    U32,
    U64,
    I32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Hotkeys,
    Windows,
    MapNotes,
    FamiliarBar,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingType {
    Bool,
    Int {
        repr: Integer,
        min: i64,
        max: i64,
        or_zero: bool,
    },
    Float {
        min: f64,
        max: f64,
        step: f64,
        auto: bool,
    },
    Enum(Vec<String>),
    String {
        max_bytes: usize,
        language: bool,
    },
    Pair {
        repr: Integer,
        min: i64,
        max: i64,
    },
    Bindings,
    IdList {
        max_items: usize,
    },
    Records {
        kind: RecordKind,
        max_items: usize,
    },
}

impl SettingType {
    pub fn accepts(&self, value: &Value) -> bool {
        match self {
            Self::Bool => value.is_bool(),
            Self::Int {
                min, max, or_zero, ..
            } => value
                .as_integer()
                .is_some_and(|n| (*min..=*max).contains(&n) || (*or_zero && n == 0)),
            Self::Float { min, max, step, auto } => {
                if *auto && value.as_str() == Some("auto") {
                    return true;
                }
                number(value).is_some_and(|n| {
                    let ticks = (n - min) / step;
                    (*min..=*max).contains(&n) && (ticks - ticks.round()).abs() <= 1e-5
                })
            }
            Self::Enum(values) => value
                .as_str()
                .is_some_and(|name| values.iter().any(|v| v == name)),
            Self::String { max_bytes, language } => value.as_str().is_some_and(|value| {
                value.len() <= *max_bytes
                    && (!*language || value.is_empty() || cs_formats::strings::language_key(value).is_ok())
            }),
            Self::Pair { min, max, .. } => value.as_array().is_some_and(|items| {
                items.len() == 2
                    && items
                        .iter()
                        .all(|v| v.as_integer().is_some_and(|n| (*min..=*max).contains(&n)))
            }),
            Self::Bindings => value.as_table().is_some_and(|bindings| {
                bindings.len() <= 256
                    && bindings.iter().all(|(action, keys)| {
                        controls::action(action).is_some()
                            && action != "escape"
                            && keys.as_array().is_some_and(|keys| {
                                keys.len() <= 4
                                    && keys.iter().all(|key| {
                                        key.as_str()
                                            .is_some_and(|key| controls::Chord::parse(key).is_ok())
                                    })
                            })
                    })
            }),
            Self::IdList { max_items } => value
                .as_array()
                .is_some_and(|ids| ids.len() <= *max_items && ids.iter().all(|n| unsigned(n, u32::MAX))),
            Self::Records { kind, max_items } => records(*kind, *max_items, value),
        }
    }
}

pub(crate) fn number(value: &Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|v| v as f64))
        .filter(|v| v.is_finite())
}

fn unsigned(value: &Value, max: u32) -> bool {
    value
        .as_integer()
        .is_some_and(|v| (0..=i64::from(max)).contains(&v))
}

fn records(kind: RecordKind, max_items: usize, value: &Value) -> bool {
    if kind == RecordKind::Windows {
        return value.as_table().is_some_and(|windows| {
            windows.len() <= max_items
                && windows.iter().all(|(name, value)| {
                    crate::is_valid_segment(name)
                        // Every field is optional: a missing one keeps the window's layout and registry value
                        // (UIS-026), as MAP-460's sparse registry translations need (spec#65 default).
                        && value.as_table().is_some_and(|row| {
                            row.iter().all(|(key, value)| match key.as_str() {
                                "x" | "y" | "w" | "h" => value
                                    .as_integer()
                                    .is_some_and(|n| i32::try_from(n).is_ok()),
                                "visible" | "locked" => value.is_bool(),
                                "layout" => unsigned(value, u8::MAX.into()),
                                "dock" => value.as_table().is_some_and(|dock| {
                                    dock.len() == 2
                                        && dock
                                            .get("to")
                                            .and_then(Value::as_str)
                                            .is_some_and(crate::is_valid_segment)
                                        && matches!(
                                            dock.get("side").and_then(Value::as_str),
                                            Some("above" | "below" | "left" | "right")
                                        )
                                }),
                                _ => false,
                            })
                        })
                })
        });
    }
    value.as_array().is_some_and(|rows| {
        rows.len() <= max_items
            && rows.iter().all(|row| {
                let Some(row) = row.as_table() else {
                    return false;
                };
                let int = |key, max| row.get(key).is_some_and(|value| unsigned(value, max));
                match kind {
                    RecordKind::Hotkeys => {
                        row.len() == 4
                            && int("layout", 255)
                            && int("page", 255)
                            && int("slot", 255)
                            && row.get("ref").and_then(Value::as_str).is_some_and(hotkey_ref)
                    }
                    RecordKind::MapNotes => {
                        row.len() == 5
                            && int("page", 65535)
                            && int("kind", 255)
                            && ["u", "v"].iter().all(|key| {
                                row.get(*key)
                                    .and_then(number)
                                    .is_some_and(|n| n.abs() <= f64::from(f32::MAX))
                            })
                            && row
                                .get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.len() <= 40)
                    }
                    RecordKind::FamiliarBar => row.len() == 2 && int("slot", 255) && int("skill", u32::MAX),
                    RecordKind::Windows => false,
                }
            })
    })
}

fn hotkey_ref(value: &str) -> bool {
    value.len() <= 64
        && value.split_once(':').is_some_and(|(kind, id)| match kind {
            "action" => controls::action(id).is_some(),
            "command" => crate::engine::front::word(id),
            "skill" | "item" => id.parse::<u32>().is_ok(),
            _ => false,
        })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: String,
    pub ty: SettingType,
    /// Remembered state can be absent until first written.
    pub default: Option<Value>,
    pub scope: Scope,
    pub applies: Applies,
    pub preview: bool,
    pub remembered: bool,
    /// Profile key supplying the default, where SET-005 defines one.
    pub default_from: Option<&'static str>,
    /// Dynamic restrictions also checked by the runtime against the platform or release.
    pub availability: Availability,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Availability {
    #[default]
    Always,
    WindowMode,
    Resolution,
    Monitor,
    RefreshRate,
    Msaa,
    Language,
    CursorLayout,
    DeveloperFull,
}

pub type Schema = BTreeMap<String, Setting>;

impl Setting {
    pub(crate) fn new(
        key: &str,
        ty: SettingType,
        default: Option<Value>,
        scope: Scope,
        applies: Applies,
    ) -> Self {
        Self {
            key: key.into(),
            ty,
            default,
            scope,
            applies,
            preview: false,
            remembered: false,
            default_from: None,
            availability: Availability::Always,
        }
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    for entry in [
        Entry::switch(
            "hud.alerts.enabled",
            ValueType::Bool,
            true,
            "Default for interface.alerts.",
        ),
        Entry::constant(
            "hud.minimap.alpha_steps",
            ValueType::int(1, 7),
            7,
            "Number of minimap opacity steps.",
        ),
        Entry::constant(
            "hud.buffs.per_row",
            ValueType::int(1, 1024),
            20,
            "Default maximum buffs per row.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

/// The engine schema with defaults inherited from the profile. SET-040 applies after this layer.
pub fn schema(profile: &Profile) -> Schema {
    schema_with_bindings(profile, profile.front_data().bindings.as_deref())
}

pub(crate) fn schema_with_bindings(profile: &Profile, bindings: Option<&[controls::Binding]>) -> Schema {
    use Applies::{Confirm, Frame, Reload, Restart};
    use Integer::{I32, U8, U16, U32, U64};
    use Scope::{Account, Character, Realm, Session};

    let mut entries = BTreeMap::new();
    let mut add = |key: &str, ty, default, scope, applies| {
        entries.insert(key.to_owned(), Setting::new(key, ty, default, scope, applies));
    };
    let enumerated = |names: &[&str]| SettingType::Enum(names.iter().map(|v| (*v).to_owned()).collect());
    let int = |repr, min, max| SettingType::Int {
        repr,
        min,
        max,
        or_zero: false,
    };
    let zero_or = |repr, min, max| SettingType::Int {
        repr,
        min,
        max,
        or_zero: true,
    };
    let float = |min, max, step| SettingType::Float {
        min,
        max,
        step,
        auto: false,
    };
    let string = |max_bytes, language| SettingType::String { max_bytes, language };
    let text = |s: &str| Some(Value::String(s.into()));
    let boolean = |v| Some(Value::Boolean(v));
    let integer = |v| Some(Value::Integer(v));
    let decimal = |v| Some(Value::Float(v));

    add(
        "video.window_mode",
        enumerated(&["windowed", "borderless", "fullscreen"]),
        text("windowed"),
        Realm,
        Confirm,
    );
    add(
        "video.resolution",
        SettingType::Pair {
            repr: U16,
            min: 640,
            max: 16384,
        },
        Some(Value::Array(vec![Value::Integer(1280), Value::Integer(720)])),
        Realm,
        Confirm,
    );
    add("video.monitor", string(128, false), text(""), Realm, Confirm);
    add(
        "video.refresh_rate",
        zero_or(U16, 24, 1000),
        integer(0),
        Realm,
        Confirm,
    );
    add("video.vsync", SettingType::Bool, boolean(true), Realm, Frame);
    add("video.frame_cap", zero_or(U16, 30, 500), integer(0), Realm, Frame);
    add(
        "video.background_fps",
        zero_or(U16, 5, 500),
        integer(30),
        Realm,
        Frame,
    );
    add(
        "video.msaa",
        enumerated(&["off", "x2", "x4"]),
        text("off"),
        Realm,
        Frame,
    );
    add(
        "video.brightness",
        float(0.5, 2.0, 0.05),
        decimal(1.0),
        Realm,
        Frame,
    );
    add(
        "video.texture_quality",
        enumerated(&["high", "medium", "low"]),
        text("high"),
        Realm,
        Reload,
    );
    for key in [
        "video.texture_quality_characters",
        "video.texture_quality_objects",
        "video.texture_quality_terrain",
    ] {
        add(
            key,
            enumerated(&["same", "high", "medium", "low"]),
            text("same"),
            Realm,
            Reload,
        );
    }
    let view_min = profile
        .int("view.distance_min")
        .or_else(|| profile.float("view.distance_min").map(|n| n.ceil() as i64))
        .unwrap_or(128);
    let view_max = profile
        .int("view.distance_max")
        .or_else(|| profile.float("view.distance_max").map(|n| n.floor() as i64))
        .unwrap_or(512);
    add(
        "video.view_distance",
        int(U16, view_min.clamp(0, 65535), view_max.clamp(0, 65535)),
        integer(view_max.clamp(0, 65535)),
        Realm,
        Frame,
    );
    add(
        "video.terrain_detail",
        enumerated(&["classic", "full"]),
        text(profile.str("terrain.lod").unwrap_or("classic")),
        Realm,
        Frame,
    );
    add("video.shadows", SettingType::Bool, boolean(true), Realm, Frame);
    add(
        "video.character_detail",
        enumerated(&["normal", "reduced"]),
        text("normal"),
        Realm,
        Frame,
    );
    add(
        "video.character_limit",
        zero_or(U16, 10, 4096),
        integer(0),
        Realm,
        Frame,
    );
    add(
        "effects.weapon_effects",
        SettingType::Bool,
        boolean(true),
        Realm,
        Frame,
    );
    add(
        "effects.detail",
        enumerated(&["full", "reduced"]),
        text("full"),
        Realm,
        Frame,
    );
    add(
        "effects.primitive_limit",
        int(U32, 64, 1_048_576),
        integer(profile.int("render.transparent_max").unwrap_or(16384)),
        Realm,
        Frame,
    );
    add(
        "ui.scale",
        SettingType::Float {
            min: 1.0,
            max: 3.0,
            step: 0.25,
            auto: true,
        },
        decimal(1.0),
        Realm,
        Frame,
    );
    add(
        "interface.cursor",
        enumerated(&["system", "image"]),
        text(profile.str(ui::CURSOR).unwrap_or("system")),
        Realm,
        Frame,
    );

    for (key, profile_key) in [
        ("audio.master_volume", audio::MASTER_VOLUME),
        ("audio.music_volume", audio::MUSIC_VOLUME),
        ("audio.effects_volume", audio::EFFECTS_VOLUME),
        ("audio.ambience_volume", audio::AMBIENCE_VOLUME),
    ] {
        add(
            key,
            float(0.0, 1.0, 0.01),
            decimal((profile.float(profile_key).unwrap_or(1.0) * 100.0).round() / 100.0),
            Realm,
            Frame,
        );
    }
    add(
        "audio.music",
        SettingType::Bool,
        boolean(profile.bool(audio::MUSIC).unwrap_or(true)),
        Realm,
        Frame,
    );
    add(
        "audio.effects",
        SettingType::Bool,
        boolean(profile.bool(audio::EFFECTS).unwrap_or(true)),
        Realm,
        Frame,
    );
    add(
        "audio.effect_distance",
        int(U8, 20, 48),
        integer(profile.int(audio::EFFECT_DISTANCE).unwrap_or(48)),
        Realm,
        Frame,
    );
    add(
        "audio.mute_in_background",
        SettingType::Bool,
        boolean(profile.bool(audio::MUTE_IN_BACKGROUND).unwrap_or(false)),
        Realm,
        Frame,
    );

    let defaults = bindings.is_none().then(controls::default_bindings);
    let chords = bindings
        .or(defaults.as_deref())
        .unwrap_or_default()
        .iter()
        .filter(|binding| binding.action != "escape")
        .map(|binding| {
            (
                binding.action.clone(),
                Value::Array(
                    binding
                        .keys
                        .iter()
                        .map(|chord| Value::String(chord.to_string()))
                        .collect(),
                ),
            )
        })
        .collect();
    add(
        "input.bindings",
        SettingType::Bindings,
        Some(Value::Table(chords)),
        Realm,
        Frame,
    );
    add(
        "input.mouse_scale",
        float(0.25, 4.0, 0.05),
        decimal(1.0),
        Realm,
        Frame,
    );
    add(
        "input.wheel_scale",
        float(0.25, 4.0, 0.05),
        decimal(1.0),
        Realm,
        Frame,
    );
    add(
        "input.invert_pitch",
        SettingType::Bool,
        boolean(false),
        Realm,
        Frame,
    );
    add(
        "input.hold_cursor_on_drag",
        SettingType::Bool,
        boolean(true),
        Realm,
        Frame,
    );
    add(
        "input.drag_motion",
        enumerated(&["cursor", "raw"]),
        text(profile.str("controls.drag_motion").unwrap_or("raw")),
        Realm,
        Frame,
    );
    add("input.edge_turn", SettingType::Bool, boolean(true), Realm, Frame);
    add(
        "input.confine_cursor",
        enumerated(&["never", "fullscreen", "always"]),
        text("fullscreen"),
        Realm,
        Frame,
    );
    add(
        "screenshot.hide_ui",
        SettingType::Bool,
        boolean(false),
        Realm,
        Frame,
    );

    add("interface.language", string(35, true), text(""), Realm, Restart);
    for key in [
        "interface.names",
        "interface.chat_enabled",
        "interface.info_enabled",
        "interface.mini_menu",
    ] {
        add(key, SettingType::Bool, boolean(true), Character, Frame);
    }
    let views = profile.list("hud.chat.views").map_or(4, <[_]>::len);
    for key in ["interface.chat_view", "interface.info_view"] {
        add(
            key,
            int(U8, 0, views.saturating_sub(1).min(255) as i64),
            integer(0),
            Character,
            Frame,
        );
    }
    let alpha = profile.int("hud.minimap.alpha_steps").unwrap_or(7);
    add(
        "interface.minimap_alpha",
        int(U8, 0, alpha),
        integer(alpha),
        Character,
        Frame,
    );
    let buffs = profile.int("hud.buffs.per_row").unwrap_or(20);
    add(
        "interface.buffs_per_row",
        int(U8, 0, buffs),
        integer(buffs),
        Character,
        Frame,
    );
    add(
        "interface.damage_numbers",
        SettingType::Bool,
        boolean(profile.bool("effects.damage_numbers").unwrap_or(false)),
        Realm,
        Frame,
    );
    add(
        "interface.alerts",
        SettingType::Bool,
        boolean(profile.bool("hud.alerts.enabled").unwrap_or(true)),
        Realm,
        Frame,
    );
    add(
        "interface.stats_overlay",
        enumerated(&["off", "fps", "basic", "full"]),
        text("off"),
        Realm,
        Frame,
    );
    add(
        "interface.stats_corner",
        enumerated(&["top_left", "top_right", "bottom_left", "bottom_right"]),
        text("top_left"),
        Realm,
        Frame,
    );
    for key in ["helper.mute_messages", "helper.mute_quest_talks"] {
        add(key, SettingType::Bool, boolean(false), Character, Frame);
    }
    add(
        "familiar.hide_balloons",
        SettingType::Bool,
        boolean(false),
        Session,
        Frame,
    );
    add(
        "familiar.loot_stackable",
        SettingType::Bool,
        boolean(true),
        Session,
        Frame,
    );
    add(
        "familiar.loot_min_value",
        int(U64, 0, 2_147_483_647),
        integer(0),
        Session,
        Frame,
    );

    for key in [
        "social.block_whispers",
        "social.refuse_trade",
        "social.refuse_party",
    ] {
        add(key, SettingType::Bool, boolean(false), Account, Frame);
    }

    add("state.last_world_group", int(U8, 0, 255), None, Realm, Frame);
    add(
        "state.window_position",
        SettingType::Pair {
            repr: I32,
            min: i64::from(i32::MIN),
            max: i64::from(i32::MAX),
        },
        None,
        Realm,
        Frame,
    );
    add(
        "state.camera_view",
        enumerated(controls::VIEW_KINDS),
        text(profile.str("camera.start_view").unwrap_or("orbit")),
        Character,
        Frame,
    );
    add(
        "state.hotkeys_layout",
        int(U8, 0, 3),
        integer(0),
        Character,
        Frame,
    );
    for (key, max_items, kind) in [
        ("state.hotkeys", 768, RecordKind::Hotkeys),
        ("state.windows", 128, RecordKind::Windows),
        ("state.map_notes", 256, RecordKind::MapNotes),
        ("state.familiar_bar", 16, RecordKind::FamiliarBar),
    ] {
        let default = if kind == RecordKind::Windows {
            Value::Table(toml::Table::new())
        } else {
            Value::Array(Vec::new())
        };
        add(
            key,
            SettingType::Records { max_items, kind },
            Some(default),
            Character,
            Frame,
        );
    }
    for (key, max_items) in [("quests.tracked", 16), ("state.tips_seen", 4096)] {
        add(
            key,
            SettingType::IdList { max_items },
            Some(Value::Array(Vec::new())),
            Character,
            Frame,
        );
    }

    for setting in entries.values_mut() {
        setting.remembered = setting.key.starts_with("state.") || setting.key == "quests.tracked";
        setting.preview = matches!(
            setting.key.as_str(),
            "video.brightness"
                | "audio.master_volume"
                | "audio.music_volume"
                | "audio.effects_volume"
                | "audio.ambience_volume"
        );
        setting.default_from = match setting.key.as_str() {
            "video.view_distance" => Some("view.distance_max"),
            "video.terrain_detail" => Some("terrain.lod"),
            "effects.primitive_limit" => Some("render.transparent_max"),
            "interface.cursor" => Some(ui::CURSOR),
            "interface.damage_numbers" => Some("effects.damage_numbers"),
            "interface.alerts" => Some("hud.alerts.enabled"),
            "interface.minimap_alpha" => Some("hud.minimap.alpha_steps"),
            "interface.buffs_per_row" => Some("hud.buffs.per_row"),
            "audio.master_volume" => Some(audio::MASTER_VOLUME),
            "audio.music" => Some(audio::MUSIC),
            "audio.music_volume" => Some(audio::MUSIC_VOLUME),
            "audio.effects" => Some(audio::EFFECTS),
            "audio.effects_volume" => Some(audio::EFFECTS_VOLUME),
            "audio.ambience_volume" => Some(audio::AMBIENCE_VOLUME),
            "audio.effect_distance" => Some(audio::EFFECT_DISTANCE),
            "audio.mute_in_background" => Some(audio::MUTE_IN_BACKGROUND),
            "state.camera_view" => Some("camera.start_view"),
            "input.drag_motion" => Some("controls.drag_motion"),
            _ => None,
        };
        setting.availability = match setting.key.as_str() {
            "video.window_mode" => Availability::WindowMode,
            "video.resolution" => Availability::Resolution,
            "video.monitor" => Availability::Monitor,
            "video.refresh_rate" => Availability::RefreshRate,
            "video.msaa" => Availability::Msaa,
            "interface.language" => Availability::Language,
            "interface.cursor" => Availability::CursorLayout,
            "interface.stats_overlay" => Availability::DeveloperFull,
            _ => Availability::Always,
        };
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine;

    #[test]
    fn t_set_01_complete_schema_uses_distinct_keys_and_valid_defaults() {
        let profile_schema = engine::profile_schema().unwrap();
        let profile = Profile::defaults(&profile_schema, &engine::engine_tables().unwrap());
        let settings = schema(&profile);
        assert_eq!(settings.len(), 71);
        assert!(profile.settings().is_none());
        for (key, setting) in &settings {
            assert!(
                profile_schema.entry(key).is_none(),
                "{key} also exists in the profile"
            );
            if let Some(default) = &setting.default {
                assert!(setting.ty.accepts(default), "{key} has an invalid default");
            }
        }
        assert!(settings["video.brightness"].preview);
        assert_eq!(settings["video.window_mode"].applies, Applies::Confirm);
        assert_eq!(settings["video.texture_quality"].applies, Applies::Reload);
        assert_eq!(settings["interface.language"].applies, Applies::Restart);
        assert_eq!(settings["social.refuse_trade"].scope, Scope::Account);
        assert_eq!(settings["state.windows"].scope, Scope::Character);
        assert!(settings["state.windows"].remembered);
        let hold = &settings["input.hold_cursor_on_drag"];
        assert_eq!(hold.default, Some(Value::Boolean(true)));
        assert_eq!(hold.scope, Scope::Realm);
        assert_eq!(hold.applies, Applies::Frame);
        let motion = &settings["input.drag_motion"];
        assert_eq!(motion.default, Some(Value::String("raw".into())));
        assert_eq!(motion.scope, Scope::Realm);
        assert_eq!(motion.applies, Applies::Frame);

        assert!(settings["quests.tracked"].remembered);
        assert!(
            settings["input.bindings"]
                .default
                .as_ref()
                .unwrap()
                .get("move_forward")
                .is_some()
        );
    }

    // INP-151: the camera view, the hotkey bar and the window positions are stored per character;
    // run mode is not a setting.
    #[test]
    fn inp_151_camera_view_hotkeys_and_windows_are_per_character_and_run_mode_is_not_saved() {
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let settings = schema(&profile);
        for key in ["state.camera_view", "state.hotkeys", "state.windows"] {
            assert_eq!(settings[key].scope, Scope::Character, "{key}");
            assert!(settings[key].remembered, "{key}");
        }
        assert_eq!(
            settings["state.camera_view"].default,
            Some(Value::String("orbit".into()))
        );
        assert!(
            !settings.keys().any(|key| key.contains("run")),
            "run mode is not saved"
        );
    }

    // SET-011, SET-013, SET-014: the audio, interface, helper, familiar and social rows follow the
    // spec tables in type, range, default, scope, application and preview.
    #[test]
    fn set_011_013_014_audio_interface_and_social_rows_follow_the_tables() {
        use Applies::{Frame, Restart};
        use Scope::{Account, Character, Realm, Session};
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let settings = schema(&profile);
        let int = |repr, min, max| SettingType::Int {
            repr,
            min,
            max,
            or_zero: false,
        };
        let volume = SettingType::Float {
            min: 0.0,
            max: 1.0,
            step: 0.01,
            auto: false,
        };
        let enumerated =
            |names: &[&str]| SettingType::Enum(names.iter().map(|&name| name.to_owned()).collect());
        let views = profile.list("hud.chat.views").map_or(4, <[_]>::len) as i64 - 1;
        let alpha = i64::from(crate::engine::hud::HudSettings::minimap_alpha_steps(&profile));
        let buffs = i64::from(crate::engine::hud::HudSettings::buffs_per_row(&profile));
        let damage = profile.bool("effects.damage_numbers").unwrap_or(false);
        let alerts = crate::engine::hud::HudSettings::alerts_enabled(&profile);
        let rows = [
            (
                "audio.master_volume",
                volume.clone(),
                Value::Float(1.0),
                Realm,
                Frame,
                true,
            ),
            (
                "audio.music",
                SettingType::Bool,
                Value::Boolean(true),
                Realm,
                Frame,
                false,
            ),
            (
                "audio.music_volume",
                volume.clone(),
                Value::Float(1.0),
                Realm,
                Frame,
                true,
            ),
            (
                "audio.effects",
                SettingType::Bool,
                Value::Boolean(true),
                Realm,
                Frame,
                false,
            ),
            (
                "audio.effects_volume",
                volume.clone(),
                Value::Float(1.0),
                Realm,
                Frame,
                true,
            ),
            (
                "audio.ambience_volume",
                volume,
                Value::Float(1.0),
                Realm,
                Frame,
                true,
            ),
            (
                "audio.effect_distance",
                int(Integer::U8, 20, 48),
                Value::Integer(48),
                Realm,
                Frame,
                false,
            ),
            (
                "audio.mute_in_background",
                SettingType::Bool,
                Value::Boolean(false),
                Realm,
                Frame,
                false,
            ),
            (
                "interface.language",
                SettingType::String {
                    max_bytes: 35,
                    language: true,
                },
                Value::String(String::new()),
                Realm,
                Restart,
                false,
            ),
            (
                "interface.names",
                SettingType::Bool,
                Value::Boolean(true),
                Character,
                Frame,
                false,
            ),
            (
                "interface.chat_view",
                int(Integer::U8, 0, views),
                Value::Integer(0),
                Character,
                Frame,
                false,
            ),
            (
                "interface.info_view",
                int(Integer::U8, 0, views),
                Value::Integer(0),
                Character,
                Frame,
                false,
            ),
            (
                "interface.chat_enabled",
                SettingType::Bool,
                Value::Boolean(true),
                Character,
                Frame,
                false,
            ),
            (
                "interface.info_enabled",
                SettingType::Bool,
                Value::Boolean(true),
                Character,
                Frame,
                false,
            ),
            (
                "interface.minimap_alpha",
                int(Integer::U8, 0, alpha),
                Value::Integer(alpha),
                Character,
                Frame,
                false,
            ),
            (
                "interface.damage_numbers",
                SettingType::Bool,
                Value::Boolean(damage),
                Realm,
                Frame,
                false,
            ),
            (
                "interface.alerts",
                SettingType::Bool,
                Value::Boolean(alerts),
                Realm,
                Frame,
                false,
            ),
            (
                "interface.stats_overlay",
                enumerated(&["off", "fps", "basic", "full"]),
                Value::String("off".into()),
                Realm,
                Frame,
                false,
            ),
            (
                "interface.stats_corner",
                enumerated(&["top_left", "top_right", "bottom_left", "bottom_right"]),
                Value::String("top_left".into()),
                Realm,
                Frame,
                false,
            ),
            (
                "interface.buffs_per_row",
                int(Integer::U8, 0, buffs),
                Value::Integer(buffs),
                Character,
                Frame,
                false,
            ),
            (
                "interface.mini_menu",
                SettingType::Bool,
                Value::Boolean(true),
                Character,
                Frame,
                false,
            ),
            (
                "helper.mute_messages",
                SettingType::Bool,
                Value::Boolean(false),
                Character,
                Frame,
                false,
            ),
            (
                "helper.mute_quest_talks",
                SettingType::Bool,
                Value::Boolean(false),
                Character,
                Frame,
                false,
            ),
            (
                "familiar.hide_balloons",
                SettingType::Bool,
                Value::Boolean(false),
                Session,
                Frame,
                false,
            ),
            (
                "familiar.loot_stackable",
                SettingType::Bool,
                Value::Boolean(true),
                Session,
                Frame,
                false,
            ),
            (
                "familiar.loot_min_value",
                int(Integer::U64, 0, 2_147_483_647),
                Value::Integer(0),
                Session,
                Frame,
                false,
            ),
            (
                "social.block_whispers",
                SettingType::Bool,
                Value::Boolean(false),
                Account,
                Frame,
                false,
            ),
            (
                "social.refuse_trade",
                SettingType::Bool,
                Value::Boolean(false),
                Account,
                Frame,
                false,
            ),
            (
                "social.refuse_party",
                SettingType::Bool,
                Value::Boolean(false),
                Account,
                Frame,
                false,
            ),
        ];
        for (key, ty, default, scope, applies, preview) in rows {
            let setting = &settings[key];
            assert_eq!(setting.ty, ty, "{key}");
            assert_eq!(setting.default, Some(default), "{key}");
            assert_eq!(setting.scope, scope, "{key}");
            assert_eq!(setting.applies, applies, "{key}");
            assert_eq!(setting.preview, preview, "{key}");
        }
    }

    #[test]
    fn eng_141_pacing_settings_have_their_defaults_and_ranges_and_apply_at_the_next_frame() {
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let settings = schema(&profile);
        let accepts = |key: &str, value: i64| settings[key].ty.accepts(&Value::Integer(value));

        let vsync = &settings["video.vsync"];
        assert_eq!(vsync.ty, SettingType::Bool);
        assert_eq!(vsync.default, Some(Value::Boolean(true)));
        assert_eq!(settings["video.frame_cap"].default, Some(Value::Integer(0)));
        assert_eq!(settings["video.background_fps"].default, Some(Value::Integer(30)));
        for (key, low, high) in [("video.frame_cap", 30, 500), ("video.background_fps", 5, 500)] {
            assert!(accepts(key, 0), "{key}: 0 means no cap");
            assert!(!accepts(key, low - 1), "{key}");
            assert!(accepts(key, low), "{key}");
            assert!(accepts(key, high), "{key}");
            assert!(!accepts(key, high + 1), "{key}");
            assert!(!accepts(key, -1), "{key}");
        }
        for key in ["video.vsync", "video.frame_cap", "video.background_fps"] {
            assert_eq!(settings[key].applies, Applies::Frame, "{key}");
        }
    }

    #[test]
    fn spec_65_window_rows_may_be_sparse() {
        let parse = |text: &str| text.parse::<toml::Table>().unwrap();
        let valid = |text: &str| records(RecordKind::Windows, 128, &Value::Table(parse(text)));
        assert!(valid("hotkeys = { x = 10, y = 20 }"));
        assert!(valid("chat = { w = 300, h = 200, visible = true }"));
        assert!(valid(
            "chat = { x = 1, y = 2, w = 3, h = 4, visible = true, locked = false }"
        ));
        assert!(valid("chat = {}"));
        assert!(!valid("chat = { x = 1.5 }"));
        assert!(!valid("chat = { visible = 1 }"));
        assert!(!valid("chat = { depth = 1 }"));
        assert!(!valid("chat = { x = 4294967296 }"));
    }

    #[test]
    fn window_rows_validate_layout_and_dock() {
        let valid = |text: &str| {
            let windows = format!("familiar_bar = {{ {text} }}")
                .parse::<toml::Table>()
                .unwrap();
            records(RecordKind::Windows, 128, &Value::Table(windows))
        };
        assert!(valid("layout = 255"));
        for side in ["above", "below", "left", "right"] {
            assert!(valid(&format!(
                "layout = 1, dock = {{ to = 'hotkey_bar', side = '{side}' }}"
            )));
        }
        for invalid in [
            "layout = 256",
            "layout = -1",
            "layout = 1.0",
            "dock = 'above'",
            "dock = { to = 'hotkey_bar', side = 'diagonal' }",
            "dock = { side = 'above' }",
            "dock = { to = 'hotkey_bar' }",
            "dock = { to = 'other.bar', side = 'above' }",
            "dock = { to = 'hotkey_bar', side = 'above', offset = 2 }",
        ] {
            assert!(!valid(invalid), "{invalid}");
        }
    }
}
