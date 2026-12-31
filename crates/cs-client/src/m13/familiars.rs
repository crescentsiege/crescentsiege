//! FAM-001 familiar and companion windows. The HUD keeps them hidden.

mod model;
mod runtime;
mod speech;
mod views;

pub(crate) use model::{Companion, Familiars, record_updates};
pub(crate) use views::skill_count;
pub(crate) use views::{BAR, VITALS};
pub(crate) use views::{percent, status_tooltip};

use cs_profile::ProfileValue;
use cs_ui::{NodeId, tree::UiTree};

pub(crate) use cs_profile::engine::ui_bindings::companion::service_controls;

pub(crate) fn service_control(value: &ProfileValue, tree: &UiTree, role: &str) -> Option<NodeId> {
    cs_profile::engine::ui_bindings::companion::service_control(
        value,
        &crate::hud::windows::BindingTree(tree),
        role,
    )
}

pub(crate) fn localized(
    text: crate::hud::Text<'_>,
    id: &str,
    args: &[(&str, cs_formats::strings::format::Value<'_>)],
) -> Option<String> {
    text.optional_format(id, args).or_else(|| {
        let string = cs_profile::engine::familiar_profile::FAMILIAR_STRINGS
            .iter()
            .find(|row| row.descriptor.id == id)?;
        Some(
            cs_formats::strings::format::Formatter::new("en").format(string.default_english, |name| {
                args.iter()
                    .find_map(|(key, value)| (*key == name).then_some(*value))
            }),
        )
    })
}
