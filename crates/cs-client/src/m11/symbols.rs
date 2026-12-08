//! Clan symbol source and preview layouts (CSC-083 and CSC-084).
pub(crate) use cs_profile::engine::ui_bindings::social::{Source, nation_images, sources};

pub(crate) fn texture_id(clan: u32) -> String {
    format!("@social-symbol-{clan}")
}
