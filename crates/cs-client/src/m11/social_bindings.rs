//! Social control remaps, template instances and required window styles.

use cs_profile::Profile;
use cs_ui::NodeId;

use crate::hud::windows::BindingTree;

pub(crate) fn instance_control(
    tree: &cs_ui::tree::UiTree,
    profile: &Profile,
    name: &str,
    path: &str,
) -> Option<NodeId> {
    cs_profile::engine::ui_bindings::social::instance_control(&BindingTree(tree), profile, name, path)
}

pub(crate) fn apply_window_styles(registry: &mut cs_formats::layout::registry::WindowRegistry) {
    use cs_formats::layout::WindowStyle::*;
    for (name, styles) in [
        ("player_menu", &[HideOnMove][..]),
        ("name_change", &[AlwaysOnTop, HidesOthers, HideOnMove][..]),
        ("name_change_confirm", &[AlwaysOnTop][..]),
        ("name_change_ok", &[AlwaysOnTop][..]),
        ("room_title", &[NeverFocus][..]),
    ] {
        if let Some(window) = registry.get_mut(name) {
            for &style in styles {
                if !window.styles.contains(&style) {
                    window.styles.push(style);
                }
            }
        }
    }
}
