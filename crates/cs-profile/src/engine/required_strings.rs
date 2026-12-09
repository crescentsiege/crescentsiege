//! The string IDs the client shows from fixed catalogues and message roles. Each one the default language lacks is
//! drawn as its ID in brackets (STR-004), so packaging tools can list them before a player sees one.

use std::collections::BTreeMap;

use crate::Profile;

use super::{
    controls, front,
    hud::{HudString, StringDescriptor},
    items_ui::{ItemExtraString, ItemString, MerchantString, builtin_english},
    settings,
    skills_ui::SkillString,
};

/// A string ID the client can show with a bracketed fallback, and the requirement that names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequiredString {
    pub id: String,
    pub requirement: &'static str,
}

/// Every string ID this profile makes the client show that has neither an optional reading (shown as nothing when
/// undefined) nor a built-in English text, sorted by ID:
/// - the fixed IDs of HUD-199, IWN-100, MCH-080, IXC-080 and SKC-090 not marked optional;
/// - the message roles of GST-013 (`profile/front/messages.toml`, text and title), INP-162
///   (`profile/controls/messages.toml`) and SET-064 (`messages` in `profile/ui/settings.toml`), mapped by the
///   profile, else their default IDs.
#[must_use]
pub fn required_strings(profile: &Profile) -> Vec<RequiredString> {
    let mut ids = BTreeMap::new();
    let mut add = |id: &str, requirement: &'static str| {
        if !id.is_empty() && builtin_english(id).is_none() {
            ids.entry(id.to_owned()).or_insert(requirement);
        }
    };
    let catalogues: [(&'static str, Vec<StringDescriptor>); 5] = [
        (
            "HUD-199",
            HudString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        (
            "IWN-100",
            ItemString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        (
            "MCH-080",
            MerchantString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        (
            "IXC-080",
            ItemExtraString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        (
            "SKC-090",
            SkillString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
    ];
    for (requirement, descriptors) in catalogues {
        for descriptor in descriptors.iter().filter(|descriptor| !descriptor.optional) {
            add(descriptor.id, requirement);
        }
    }
    for role in front::MESSAGE_ROLES {
        if let Some((text, title)) = front::message_ids(profile, role.name) {
            add(&text, "GST-013");
            if let Some(title) = title {
                add(title, "GST-013");
            }
        }
    }
    for (role, _) in controls::MESSAGE_ROLES {
        if let Some(message) = controls::message(profile, role) {
            add(&message.text, "INP-162");
        }
    }
    for role in settings::MESSAGE_ROLES.iter().filter(|role| !role.optional) {
        add(&settings::message_id(profile, role.name), "SET-064");
    }
    ids.into_iter()
        .map(|(id, requirement)| RequiredString { id, requirement })
        .collect()
}
