//! Window registry and UI profile defaults (LAY-040, LAY-041, UIS-010 to UIS-070).

use cs_formats::layout::registry;

use super::hud::{WindowRole, remap_type};
use crate::{
    Entry, MAX_FILE_BYTES, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError, ValueType,
    error::{Problem, ProblemKind},
};

pub const DOUBLE_CLICK_PX: &str = "ui.double_click_px";
pub const REPEAT_DELAY: &str = "ui.repeat_delay";
pub const BLINK_PERIOD: &str = "ui.blink_period";
pub const CARET_PERIOD: &str = "ui.caret_period";
pub const TOOLTIP_DELAY: &str = "ui.tooltip_delay";
pub const TOOLTIP_SINGLE_LINE_MAX: &str = "ui.tooltip_single_line_max";
pub const HIDE_ALL_RESTORE: &str = "ui.hide_all.restore";
pub const MESSAGE_BOX_MODAL: &str = "ui.message_box_modal";
pub const SLIDER_CLASSIC_OFFSET: &str = "ui.slider_classic_offset";
pub const COPY_REVERSES_CHILDREN: &str = "ui.copy_reverses_children";
pub const UNKNOWN_MARKUP: &str = "ui.markup.unknown";
pub const SHADOW_MULTILINE_REGULAR: &str = "ui.text.shadow_multiline_regular";

pub fn unknown_markup(profile: &Profile) -> cs_formats::strings::markup::UnknownTags {
    use cs_formats::strings::markup::UnknownTags;
    if profile.str(UNKNOWN_MARKUP) == Some("hide") {
        UnknownTags::Hide
    } else {
        UnknownTags::Text
    }
}

pub const TEXT_WRAP: &str = "ui.text.wrap";
pub const IME_INLINE: &str = "ui.ime_inline";
pub const CURSOR: &str = "ui.cursor";
pub const CURSORS_FILE: &str = "profile/ui/cursors.toml";

#[derive(Debug, serde::Deserialize)]
pub struct RestoreWindow {
    pub window: String,
    #[serde(default)]
    pub when: Vec<RestoreCondition>,
}

#[derive(Debug, Clone, Copy)]
pub enum RestoreCondition {
    PartyMin(u32),
    Target,
    Familiar,
}

impl RestoreCondition {
    fn parse(term: &str) -> Option<Self> {
        Some(match term {
            "target" => Self::Target,
            "familiar" => Self::Familiar,
            _ => Self::PartyMin(term.strip_prefix("party_min:")?.parse().ok()?),
        })
    }
}

impl<'de> serde::Deserialize<'de> for RestoreCondition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let term = String::deserialize(deserializer)?;
        Self::parse(&term)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown restore condition {term:?}")))
    }
}

pub(crate) fn validate_restore(file: &str, key: &str, value: &ProfileValue, problems: &mut Vec<Problem>) {
    let ProfileValue::List(rows) = value else { return };
    for (index, row) in rows.iter().enumerate() {
        let ProfileValue::Record(fields) = row else {
            continue;
        };
        if matches!(fields.get("window"), Some(ProfileValue::Str(window)) if window.trim().is_empty()) {
            problems.push(Problem::key(
                file,
                &format!("{key}.{index}.window"),
                ProblemKind::Invalid("expected a nonempty registry name".into()),
            ));
        }
        if let Some(ProfileValue::List(terms)) = fields.get("when") {
            for (condition, term) in terms.iter().enumerate() {
                if let ProfileValue::Str(term) = term
                    && RestoreCondition::parse(term).is_none()
                {
                    problems.push(Problem::key(
                        file,
                        &format!("{key}.{index}.when.{condition}"),
                        ProblemKind::Invalid(format!("unknown restore condition {term:?}")),
                    ));
                }
            }
        }
    }
}

pub fn hide_all_restore(profile: &Profile) -> Option<Vec<RestoreWindow>> {
    super::profile_fields::read(profile, HIDE_ALL_RESTORE)
}

pub const LINGER_SECONDS: &str = "ui.linger_seconds";

/// Whether the registry offers the UIS-070 image cursor mode.
pub fn has_cursor_layout(profile: &crate::Profile) -> bool {
    use cs_formats::layout::registry::{Placement, WindowLayout};

    profile.front_data().windows.get("cursor").is_some_and(|window| {
        let base = match &window.layout {
            Some(WindowLayout::Shared(_)) => true,
            Some(WindowLayout::ByNation(layouts)) => !layouts.is_empty(),
            None => false,
        };
        base || matches!(&window.place, Placement::ByWidth(variants) if !variants.is_empty())
    })
}

/// Control paths for character select, logout, cancel and options, in that order.
pub fn exit_menu_paths(profile: &Profile) -> [&str; 4] {
    let nation = profile
        .front_data()
        .creation
        .default_nation(profile)
        .unwrap_or_default();
    exit_menu_paths_for_nation(profile, nation)
}

pub(super) fn exit_menu_paths_for_nation(profile: &Profile, nation: u32) -> [&str; 4] {
    let [character, logout, cancel] = ["btn_chr", "btn_exit", "btn_cancel"]
        .map(|id| WindowRole::ExitMenu.control_id_for_nation(profile, id, nation));
    let options = profile
        .settings()
        .and_then(|settings| settings.document.get("exit_menu_options"))
        .and_then(toml::Value::as_str)
        .unwrap_or("btn_option");
    [character, logout, cancel, options]
}

/// Registers this module's profile entries (ARCH-040).
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let seconds = || ValueType::float(0.0, f64::from(f32::MAX));
    let period = || ValueType::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX));
    for entry in [
        Entry::constant(
            DOUBLE_CLICK_PX,
            ValueType::int(0, i64::from(i32::MAX)),
            5,
            "Maximum distance on each axis between double-click releases, in pixels.",
        ),
        Entry::constant(
            REPEAT_DELAY,
            seconds(),
            0.5,
            "Button hold time before repeat, in seconds.",
        ),
        Entry::constant(
            BLINK_PERIOD,
            period(),
            0.5,
            "Time between blinking button states, in seconds.",
        ),
        Entry::constant(
            CARET_PERIOD,
            period(),
            0.4,
            "Duration of each visible and hidden caret phase, in seconds.",
        ),
        Entry::constant(
            TOOLTIP_DELAY,
            seconds(),
            0.3,
            "Time for the tooltip hover timer to activate, in seconds.",
        ),
        Entry::constant(
            TOOLTIP_SINGLE_LINE_MAX,
            ValueType::int(0, i64::from(u32::MAX)),
            25,
            "Only tooltip text shorter than this many bytes can use one line.",
        ),
        Entry::constant(
            HIDE_ALL_RESTORE,
            super::profile_fields::optional(ValueType::list(
                super::profile_fields::record(
                    &[("window", ValueType::string(255))],
                    &[("when", ValueType::list(ValueType::string(20), 0, 64))],
                ),
                0,
                64,
            )),
            ProfileValue::Unset,
            "Windows and conditions for a hide-all restore. Unset restores the windows that were hidden.",
        ),
        Entry::switch(
            MESSAGE_BOX_MODAL,
            ValueType::Bool,
            false,
            "Message boxes consume unused clicks.",
        ),
        Entry::switch(
            SLIDER_CLASSIC_OFFSET,
            ValueType::Bool,
            false,
            "Use the classic slider position formula for nonzero minima.",
        ),
        Entry::switch(
            COPY_REVERSES_CHILDREN,
            ValueType::Bool,
            false,
            "Reverse child order at every depth of run-time UI copies.",
        ),
        Entry::switch(
            UNKNOWN_MARKUP,
            ValueType::enumeration(&["text", "hide"]),
            "text",
            "Choose whether markup-enabled text displays unknown tags.",
        ),
        Entry::switch(
            SHADOW_MULTILINE_REGULAR,
            ValueType::Bool,
            false,
            "Draw drop-shadowed multiline controls in the regular upright face.",
        ),
        Entry::switch(
            TEXT_WRAP,
            ValueType::enumeration(&["plain", "carry"]),
            "plain",
            "Choose how multiline text counts advances across a wrap.",
        ),
        Entry::switch(
            IME_INLINE,
            ValueType::Bool,
            true,
            "Draw input-method composition at the entry caret.",
        ),
        Entry::switch(
            CURSOR,
            ValueType::enumeration(&["system", "image"]),
            "system",
            "Default for interface.cursor.",
        ),
        Entry::constant(
            LINGER_SECONDS,
            seconds(),
            30.0,
            "Time linger textures stay resident after close, in seconds.",
        ),
    ] {
        schema.register(entry)?;
    }
    for &id in WindowRole::ExitMenu.canonical_ids() {
        schema.register(Entry::binding(
            &format!("hud.windows.exit_menu.ids.{id}"),
            remap_type(),
            id,
            "Shared or per-nation layout control ID for the world exit menu.",
        ))?;
    }
    Ok(())
}

pub(crate) fn validate_registry_file(
    source: &dyn ProfileSource,
    files: &[String],
    problems: &mut Vec<Problem>,
) {
    let id = registry::ASSET_ID;
    if !files.iter().any(|file| file == id) {
        return;
    }
    let problem = match source.read(id, MAX_FILE_BYTES) {
        Ok(bytes) => {
            let result = if source.is_complete() {
                registry::read_with_layouts(&bytes, |id| {
                    let bytes = source
                        .read(id, MAX_FILE_BYTES)
                        .map_err(|error| error.to_string())?;
                    cs_formats::layout::read(&bytes).map_err(|error| error.to_string())
                })
            } else {
                registry::read(&bytes)
            };
            result.err().map(|error| match error {
                registry::Error::Toml(inner) => ProblemKind::Syntax(inner.to_string()),
                other => ProblemKind::Invalid(other.to_string()),
            })
        }
        Err(error) => Some(ProblemKind::Source(error)),
    };
    if let Some(problem) = problem {
        problems.push(Problem::file(id, problem));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemorySource, Profile, engine};

    #[test]
    fn t_lay_03_profile_rejects_an_unresolved_centring_control() {
        let source = MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'",
            )
            .with(
                registry::ASSET_ID,
                "[panel]\nlayout = 'ui/panel.cslayout'\nplace = 'centre'\ncentre_on = 'missing'",
            )
            .with(
                "ui/panel.cslayout",
                "format = 1\ndesign_size = [100, 100]\n[root]\nkind = 'window'\nrect = [0, 0, 10, 10]",
            );
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let err = Profile::load(&source, &schema, &tables).unwrap_err();
        assert!(err.to_string().contains("centre_on: control"));
        assert!(Profile::load(&source.with_deferred_references(), &schema, &tables).is_ok());
    }

    #[test]
    fn t_lay_03_profile_loads_scaled_placement() {
        let source = MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.24'",
            )
            .with(
                registry::ASSET_ID,
                "[panel]\nlayout = 'ui/panel.cslayout'\nplace = { scaled = { fonts = true } }",
            )
            .with(
                "ui/panel.cslayout",
                "format = 1\ndesign_size = [100, 100]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 100]",
            );
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert_eq!(
            profile
                .front_data()
                .windows
                .get("panel")
                .map(|window| &window.place),
            Some(&registry::Placement::Scaled(registry::Scaled { fonts: true }))
        );
    }

    #[test] // T-UIS-02 (UIS-033), UIS-010, UIS-028, UIS-030, UIS-034, UIS-037, UIS-040, UIS-052, UIS-061, UIS-070, LAY-002.
    fn ui_profile_defaults_and_overrides() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        assert_eq!(profile.int(DOUBLE_CLICK_PX), Some(5));
        assert_eq!(profile.float(REPEAT_DELAY), Some(0.5));
        assert_eq!(profile.float(BLINK_PERIOD), Some(0.5));
        assert_eq!(profile.float(CARET_PERIOD), Some(0.4));
        assert_eq!(profile.float(TOOLTIP_DELAY), Some(0.3));
        assert_eq!(profile.int(TOOLTIP_SINGLE_LINE_MAX), Some(25));
        assert_eq!(profile.bool(MESSAGE_BOX_MODAL), Some(false));
        assert_eq!(profile.bool(SLIDER_CLASSIC_OFFSET), Some(false));
        assert_eq!(profile.bool(COPY_REVERSES_CHILDREN), Some(false));
        assert_eq!(profile.str(TEXT_WRAP), Some("plain"));
        assert_eq!(profile.bool(IME_INLINE), Some(true));
        assert_eq!(profile.str(CURSOR), Some("system"));
        assert_eq!(profile.float(LINGER_SECONDS), Some(30.0));

        let source = |values: &str| {
            MemorySource::new()
                .with(
                    "profile/profile.toml",
                    "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['ui']\n",
                )
                .with("profile/ui.toml", values)
        };
        let profile = Profile::load(
            &source(
                "ime_inline = false\nslider_classic_offset = true\ncopy_reverses_children = true\nlinger_seconds = 8\ncursor = 'image'\ntext.wrap = 'carry'",
            ),
            &schema,
            &tables,
        )
        .unwrap();
        assert_eq!(profile.bool(IME_INLINE), Some(false));
        assert_eq!(profile.bool(SLIDER_CLASSIC_OFFSET), Some(true));
        assert_eq!(profile.bool(COPY_REVERSES_CHILDREN), Some(true));
        assert_eq!(profile.str(TEXT_WRAP), Some("carry"));
        assert_eq!(profile.float(LINGER_SECONDS), Some(8.0));
        assert_eq!(profile.str(CURSOR), Some("image"));
        for values in [
            "blink_period = 0",
            "tooltip_delay = -1",
            "cursor = 'invalid'",
            "copy_reverses_children = 'true'",
            "text.wrap = 'invalid'",
        ] {
            assert!(
                Profile::load(&source(values), &schema, &tables).is_err(),
                "{values}"
            );
        }
    }
}
