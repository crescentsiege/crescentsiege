//! M12 registry windows and their inert control bindings (WKC-001).

pub(crate) mod board;
pub(crate) mod cloak_palette;
pub(crate) mod event_marks;
pub(crate) mod standing;
pub(crate) mod war_status;

use crate::hud::windows::BindingTree;
use crate::m10::field;
use cs_formats::table::Table;
use cs_profile::{Profile, ProfileValue, engine::ui_bindings::world};
use cs_ui::{
    NodeId,
    windows::{WindowId, WindowManager},
};
use std::collections::BTreeMap;

pub(crate) use cs_profile::engine::ui_bindings::{
    Kind,
    world::{indexed, number, window_names},
};

pub(crate) fn nation_images(
    ui: &mut WindowManager,
    id: WindowId,
    profile: &Profile,
    name: &str,
    nation: u32,
) {
    let Some(tree) = ui.window_mut(id).map(|window| &mut window.tree) else {
        return;
    };
    let view = BindingTree(tree);
    let Some(lookup) = world::Lookup::for_nation(&view, profile, name, nation) else {
        return;
    };
    let ids: Vec<_> = world::nation_images(&lookup)
        .map(|(candidate, id)| (id, candidate != nation))
        .collect();
    for (node, hide) in ids {
        tree.set_hidden(node, hide);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Windows {
    ids: BTreeMap<&'static str, WindowId>,
    controls: BTreeMap<&'static str, BTreeMap<String, NodeId>>,
}

impl Windows {
    pub(crate) fn register(
        &mut self,
        ui: &mut WindowManager,
        profile: &Profile,
        nation: u32,
    ) -> Vec<WindowId> {
        let mut created = Vec::new();
        for name in window_names() {
            let Some(definition) = profile.front_data().windows.get(name) else {
                self.ids.remove(name);
                continue;
            };
            let existing = ui
                .named_window(name)
                .or_else(|| self.ids.get(name).copied().filter(|&id| ui.window(id).is_some()));
            let id = if let Some(id) = existing {
                ui.set_nation(id, nation);
                Some(id)
            } else if definition.template {
                ui.instantiate(name, nation)
            } else {
                ui.create(name, nation)
            };
            if let Some(id) = id {
                self.ids.insert(name, id);
                if existing.is_none() {
                    created.push(id);
                }
            }
        }
        created
    }

    pub(crate) fn diagnose(
        &mut self,
        ui: &mut WindowManager,
        profile: &Profile,
        board_sections: Option<&Table>,
        nation: u32,
        mut missing: impl FnMut(&str, &str, &str),
    ) {
        self.controls.clear();
        for name in window_names() {
            let Some(&id) = self.ids.get(name) else {
                missing(name, name, "");
                continue;
            };
            nation_images(ui, id, profile, name, nation);
            let Some(window) = ui.window(id) else { continue };
            if window.tree.root().is_none() {
                missing(name, name, "");
                continue;
            }
            let bindings = world::expand(&BindingTree(&window.tree), profile, name, nation, board_sections);
            for path in bindings.missing_required() {
                missing(name, window.layout_asset().unwrap_or(name), path);
            }
            self.controls.insert(name, bindings.controls());
        }
    }

    pub(crate) fn id(&self, name: &str) -> Option<WindowId> {
        self.ids.get(name).copied()
    }

    pub(crate) fn control(&self, name: &str, path: &str) -> Option<NodeId> {
        self.controls.get(name)?.get(path).copied()
    }
}

pub(crate) fn integer(row: &ProfileValue, key: &str) -> Option<i64> {
    match field(row, key)? {
        ProfileValue::Int(value) => Some(*value),
        _ => None,
    }
}

pub(crate) fn list<'a>(row: &'a ProfileValue, key: &str) -> &'a [ProfileValue] {
    match field(row, key) {
        Some(ProfileValue::List(list)) => list,
        _ => &[],
    }
}

pub(crate) fn code_name(code: crate::session::scenes::WkcCode) -> String {
    use crate::session::scenes::WkcCode::*;
    match code {
        Ok => "ok",
        NotAllowed => "not_allowed",
        NotOpen => "not_open",
        WrongZone => "wrong_zone",
        NotFound => "not_found",
        Offline => "offline",
        Dead => "dead",
        OtherNation => "other_nation",
        NotLeader => "not_leader",
        NotMember => "not_member",
        Busy => "busy",
        Already => "already",
        Full => "full",
        Level => "level",
        NotEnoughMoney => "not_enough_money",
        NotEnoughTreasury => "not_enough_treasury",
        MoneyLimit => "money_limit",
        TooLong => "too_long",
        Invalid => "invalid",
        NoSpace => "no_space",
        Limit => "limit",
        Declined => "declined",
        Cancelled => "cancelled",
        NotNominee => "not_nominee",
        NotRuler => "not_ruler",
        NotSenator => "not_senator",
        TooSoon => "too_soon",
        NoRuler => "no_ruler",
        InProgress => "in_progress",
        NotInProgress => "not_in_progress",
        Password => "password",
        NotReady => "not_ready",
        InParty => "in_party",
        Nothing => "nothing",
        Unavailable => "unavailable",
        NotEnoughPoints => "not_enough_points",
        Failed => "failed",
        TooFew => "too_few",
        Unknown(byte) => return byte.to_string(),
    }
    .into()
}

// The world resolver borrows the profile, so keep the live tree view by value.
pub(crate) use world::Lookup;
