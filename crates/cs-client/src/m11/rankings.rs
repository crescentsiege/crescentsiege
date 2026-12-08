//! Profile-selected ranking layouts and input bindings (CSC-090).
pub(crate) use cs_profile::engine::ui_bindings::social::{Config, Group, rows};

use std::collections::BTreeSet;

use cs_profile::Profile;

use super::clan::string_field;

pub(crate) fn apply_window_styles(
    profile: &Profile,
    registry: &mut cs_formats::layout::registry::WindowRegistry,
) {
    for (name, _) in rows(profile) {
        if let Some(window) = registry.get_mut(name)
            && window.styles.is_empty()
        {
            window.styles.push(cs_formats::layout::WindowStyle::NeverFocus);
        }
    }
}

/// Preserve the effective binding's key, modifiers and gate for hold actions.
pub(crate) fn hold_actions(profile: &Profile) -> BTreeSet<String> {
    rows(profile)
        .filter(|(_, row)| string_field(Some(row), "open") == Some("hold"))
        .filter_map(|(_, row)| Some(string_field(Some(row), "action")?.to_owned()))
        .collect()
}
